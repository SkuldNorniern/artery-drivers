use crate::air::Air;
use crate::cipher::{Cipher, Keys};
use crate::link::{self, Plan, Sweep};
use ieee80211::data::{Direction, ETHERNET_HEADER, ETHERTYPE_EAPOL, from_ethernet, to_ethernet};
use ieee80211::header::{
    FLAG_FROM_DS, FLAG_PROTECTED, FLAG_TO_DS, Header, SUBTYPE_ACTION, SUBTYPE_BEACON,
    SUBTYPE_DEAUTHENTICATION, SUBTYPE_DISASSOCIATION, SUBTYPE_PROBE_RESPONSE, TYPE_DATA,
    TYPE_MANAGEMENT,
};
use ieee80211::management::write_probe_request;
use ieee80211::{Address, BROADCAST};
use wifiport::message::{Bind, FRAME_MAX, FrameKind, InstallKey, KeyKind, Message, Refusal, Scan};

const RATES: [u8; 8] = [0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24];
const SEQUENCE_MASK: u16 = 0x0fff;
const NETWORKS_MAX: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received<'a> {
    pub data: &'a [u8],
    pub channel: u8,
    pub rssi: i8,
    pub fcs_error: bool,
    pub decrypted: bool,
}

fn report_transmit<S: Sink>(sent: bool, sink: &mut S) {
    if !sent {
        sink.stack(&Message::Failed(Refusal::Transmit));
    }
}

pub trait Sink {
    fn stack(&mut self, message: &Message<'_>);
    fn frame(&mut self, kind: FrameKind, channel: u8, rssi: i8, data: &[u8]);
    fn ethernet(&mut self, frame: &[u8]);
    fn carrier(&mut self, up: bool);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanReport {
    pub channels: u8,
    pub frames: u16,
    pub networks: u8,
}

struct Run {
    sweep: Sweep,
    deadline: u64,
    channels: u8,
    frames: u16,
    bssids: [Address; NETWORKS_MAX],
    networks: u8,
}

impl Run {
    fn hear(&mut self, header: &Header) {
        self.frames = self.frames.saturating_add(1);
        if header.kind != TYPE_MANAGEMENT
            || !matches!(header.subtype, SUBTYPE_BEACON | SUBTYPE_PROBE_RESPONSE)
        {
            return;
        }
        let known = usize::from(self.networks);
        if self.bssids[..known].contains(&header.address3) {
            return;
        }
        if let Some(slot) = self.bssids.get_mut(known) {
            *slot = header.address3;
            self.networks += 1;
        }
    }
}

pub struct Session {
    address: Address,
    plan: Plan,
    cipher: Cipher,
    bound: Option<Bind>,
    authorized: bool,
    offloaded: bool,
    scan: Option<Run>,
    report: Option<ScanReport>,
    keys: Keys,
    sequence: u16,
    plain: [u8; FRAME_MAX],
    sealed: [u8; FRAME_MAX],
}

impl Session {
    pub const fn new(address: Address, plan: Plan, cipher: Cipher) -> Self {
        Self {
            address,
            plan,
            cipher,
            bound: None,
            authorized: false,
            offloaded: false,
            scan: None,
            report: None,
            keys: Keys::new(cipher),
            sequence: 0,
            plain: [0; FRAME_MAX],
            sealed: [0; FRAME_MAX],
        }
    }

    pub const fn carrier(&self) -> bool {
        self.authorized
    }

    pub fn deadline(&self) -> Option<u64> {
        self.scan.as_ref().map(|run| run.deadline)
    }

    pub fn command<A: Air, S: Sink>(
        &mut self,
        air: &mut A,
        sink: &mut S,
        message: &Message<'_>,
        now: u64,
    ) {
        let refusal = match message {
            Message::Scan(scan) => self.request_scan(air, scan, now, sink),
            Message::SetChannel(channel) => {
                if self.scan.is_some() || self.offloaded {
                    Err(Refusal::Busy)
                } else {
                    air.tune(*channel).then_some(()).ok_or(Refusal::NoChannel)
                }
            }
            Message::InstallKey(key) => match self.bound {
                Some(_) => self.install(air, key),
                None => Err(Refusal::NotBound),
            },
            Message::RemoveKeys => {
                self.remove_keys(air);
                self.authorize(false, sink);
                Ok(())
            }
            Message::Bind(bind) => air.bind(bind).map(|()| self.bound = Some(*bind)),
            Message::Authorize(open) => {
                self.authorize(*open, sink);
                Ok(())
            }
            Message::Unbind => {
                self.bound = None;
                self.remove_keys(air);
                air.unbind();
                self.authorize(false, sink);
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(refusal) = refusal {
            sink.stack(&Message::Failed(refusal));
        }
    }

    fn install<A: Air>(&mut self, air: &mut A, key: &InstallKey) -> Result<(), Refusal> {
        if self.cipher.in_radio() && key.kind != KeyKind::Integrity {
            air.install_key(key)?;
        }
        self.keys.install(key)
    }

    fn remove_keys<A: Air>(&mut self, air: &mut A) {
        if self.cipher.in_radio() {
            air.remove_keys();
        }
        self.keys.clear();
    }

    fn authorize<S: Sink>(&mut self, open: bool, sink: &mut S) {
        let open = open
            && self
                .bound
                .is_some_and(|bind| bind.open || self.keys.has_pairwise());
        if open != self.authorized {
            self.authorized = open;
            sink.carrier(open);
        }
    }

    fn request_scan<A: Air, S: Sink>(
        &mut self,
        air: &mut A,
        scan: &Scan,
        now: u64,
        sink: &mut S,
    ) -> Result<(), Refusal> {
        if self.scan.is_some() || self.offloaded {
            return Err(Refusal::Busy);
        }
        match air.offload_scan(scan) {
            Some(started) => started.map(|()| self.offloaded = true),
            None => self.start(air, scan, now, sink),
        }
    }

    pub fn offloaded_scan_done<S: Sink>(&mut self, sink: &mut S, completed: bool) {
        if !self.offloaded {
            return;
        }
        self.offloaded = false;
        if !completed {
            sink.stack(&Message::Failed(Refusal::NoChannel));
        }
        sink.stack(&Message::ScanDone);
    }

    fn start<A: Air, S: Sink>(
        &mut self,
        air: &mut A,
        scan: &Scan,
        now: u64,
        sink: &mut S,
    ) -> Result<(), Refusal> {
        if self.scan.is_some() {
            return Err(Refusal::Busy);
        }
        self.scan = Some(Run {
            sweep: Sweep::new(scan, self.plan)?,
            deadline: now,
            channels: 0,
            frames: 0,
            bssids: [[0; 6]; NETWORKS_MAX],
            networks: 0,
        });
        self.tick(air, sink, now);
        Ok(())
    }

    pub fn tick<A: Air, S: Sink>(&mut self, air: &mut A, sink: &mut S, now: u64) {
        while let Some(run) = &mut self.scan {
            if now < run.deadline {
                return;
            }
            let Some((channel, dwell_ms, active)) = run.sweep.next() else {
                if run.channels == 0 {
                    sink.stack(&Message::Failed(Refusal::NoChannel));
                }
                sink.stack(&Message::ScanDone);
                self.report = Some(ScanReport {
                    channels: run.channels,
                    frames: run.frames,
                    networks: run.networks,
                });
                self.scan = None;
                return;
            };
            if !air.tune(channel) {
                continue;
            }
            run.channels = run.channels.saturating_add(1);
            run.deadline = now + u64::from(dwell_ms);
            if !active {
                continue;
            }
            let sequence = self.sequence;
            self.sequence = (sequence + 1) & SEQUENCE_MASK;
            if let Ok(length) =
                write_probe_request(&mut self.plain, self.address, b"", &RATES, sequence)
            {
                air.transmit(&self.plain[..length]);
            }
        }
    }

    pub fn take_scan_report(&mut self) -> Option<ScanReport> {
        self.report.take()
    }

    pub fn frame<A: Air, S: Sink>(
        &mut self,
        air: &mut A,
        sink: &mut S,
        kind: FrameKind,
        data: &[u8],
    ) {
        match kind {
            FrameKind::Management => {
                report_transmit(air.transmit(data), sink);
            }
            FrameKind::ProtectedManagement => {
                let sent = self
                    .keys
                    .seal(data, &mut self.sealed)
                    .is_some_and(|length| air.transmit(&self.sealed[..length]));
                report_transmit(sent, sink);
            }
            FrameKind::Eapol => {
                let Some(bind) = self.bound else {
                    sink.stack(&Message::Failed(Refusal::NotBound));
                    return;
                };
                let sequence = self.next_sequence();
                let sent =
                    link::eapol_frame(&mut self.plain, bind.bssid, self.address, sequence, data)
                        .is_some_and(|length| self.emit(air, length, self.keys.has_pairwise()));
                report_transmit(sent, sink);
            }
        }
    }

    pub fn ethernet<A: Air>(&mut self, air: &mut A, ethernet: &[u8]) {
        let Some(bind) = self.bound else {
            return;
        };
        if !self.authorized {
            return;
        }
        let sequence = self.next_sequence();
        if let Ok(length) = from_ethernet(
            &mut self.plain,
            Direction::ToAccessPoint,
            bind.bssid,
            ethernet,
            sequence,
        ) {
            self.emit(air, length, !bind.open);
        }
    }

    fn next_sequence(&mut self) -> u16 {
        let sequence = self.sequence;
        self.sequence = (sequence + 1) & SEQUENCE_MASK;
        sequence
    }

    fn emit<A: Air>(&mut self, air: &mut A, length: usize, protect: bool) -> bool {
        if !protect {
            air.transmit(&self.plain[..length])
        } else {
            self.keys
                .seal(&self.plain[..length], &mut self.sealed)
                .is_some_and(|sealed| air.transmit(&self.sealed[..sealed]))
        }
    }

    pub fn receive<S: Sink>(&mut self, sink: &mut S, received: &Received<'_>) {
        if received.fcs_error {
            return;
        }
        let frame = received.data;
        let Ok((header, _)) = Header::parse(frame) else {
            return;
        };
        if let Some(run) = &mut self.scan {
            run.hear(&header);
        }
        let group = header.address1[0] & 1 != 0;
        if header.address1 != self.address && !group {
            return;
        }
        let protected = header.flags & FLAG_PROTECTED != 0 || received.decrypted;
        match header.kind {
            TYPE_MANAGEMENT if received.decrypted => sink.frame(
                FrameKind::ProtectedManagement,
                received.channel,
                received.rssi,
                frame,
            ),
            TYPE_MANAGEMENT if protected => {
                if let Some(length) = self.keys.open(frame, &mut self.plain) {
                    sink.frame(
                        FrameKind::ProtectedManagement,
                        received.channel,
                        received.rssi,
                        &self.plain[..length],
                    );
                }
            }
            TYPE_MANAGEMENT
                if header.address1 == BROADCAST
                    && matches!(
                        header.subtype,
                        SUBTYPE_DISASSOCIATION | SUBTYPE_DEAUTHENTICATION | SUBTYPE_ACTION
                    ) =>
            {
                if let Some(length) = self.keys.verify_broadcast(frame) {
                    sink.frame(
                        FrameKind::ProtectedManagement,
                        received.channel,
                        received.rssi,
                        &frame[..length],
                    );
                }
            }
            TYPE_MANAGEMENT
                if self.keys.pmf_active()
                    && matches!(
                        header.subtype,
                        SUBTYPE_DISASSOCIATION | SUBTYPE_DEAUTHENTICATION | SUBTYPE_ACTION
                    ) => {}
            TYPE_MANAGEMENT => {
                sink.frame(
                    FrameKind::Management,
                    received.channel,
                    received.rssi,
                    frame,
                );
            }
            TYPE_DATA => self.receive_data(sink, received, protected),
            _ => {}
        }
    }

    fn receive_data<S: Sink>(&mut self, sink: &mut S, received: &Received<'_>, protected: bool) {
        let frame = received.data;
        let Ok((header, _)) = Header::parse(frame) else {
            return;
        };
        let bssid = self.bound.map(|bind| bind.bssid);
        let from_access_point = header.flags & (FLAG_TO_DS | FLAG_FROM_DS) == FLAG_FROM_DS;
        let source_ok = match bssid {
            Some(bssid) => header.address2 == bssid,
            None => !protected,
        };
        if !from_access_point || !source_ok {
            return;
        }
        let plain = if protected && !received.decrypted {
            match self.keys.open(frame, &mut self.plain) {
                Some(length) => &self.plain[..length],
                None => return,
            }
        } else {
            frame
        };
        let mut ethernet = [0u8; FRAME_MAX];
        let Ok(length) = to_ethernet(plain, Direction::FromAccessPoint, &mut ethernet) else {
            return;
        };
        if u16::from_be_bytes([ethernet[12], ethernet[13]]) == ETHERTYPE_EAPOL {
            sink.frame(
                FrameKind::Eapol,
                received.channel,
                received.rssi,
                &ethernet[ETHERNET_HEADER..length],
            );
        } else if self.authorized && protected != self.bound.is_some_and(|bind| bind.open) {
            sink.ethernet(&ethernet[..length]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{BAND_2GHZ, Channel};
    use crate::rig::{Inbound, Rig, Wire};
    use ieee80211::header::SUBTYPE_PROBE_REQUEST;
    use ieee80211::management::{Advertisement, CAPABILITY_ESS, write_beacon};
    use std::collections::VecDeque;
    use std::mem::take;
    use wifiport::message::MAX_BYTES;
    use wifisim::access_point::{AccessPoint, Secrets};
    use wland::bip;
    use wland::ccmp::Ccmp;
    use wland::station::{Action, Entropy, SCAN_DWELL_MS, Security, Station, Status};
    use wland::supplicant::Akm;

    const STATION: Address = [2, 0, 0, 0, 0, 2];
    const BSSID: Address = [2, 0, 0, 0, 0, 1];
    const BSSID_SAE: Address = [2, 0, 0, 0, 0, 3];
    const TK: [u8; 16] = [0x5a; 16];
    const GTK: [u8; 16] = [0xa5; 16];
    const IGTK: [u8; 16] = [0x6c; 16];
    const PAYLOAD: [u8; 4] = [1, 2, 3, 4];
    const SSID: &[u8] = b"simnet";
    const PASSPHRASE: &[u8] = b"correct horse";
    const GATEWAY: [u8; 4] = [10, 0, 2, 2];
    const SWEEP: Plan = Plan::new(&[
        Channel {
            number: 1,
            active: true,
        },
        Channel {
            number: 6,
            active: true,
        },
        Channel {
            number: 11,
            active: true,
        },
        Channel {
            number: 36,
            active: true,
        },
    ]);
    const NETWORKS: [(u8, &[u8], Address); 4] = [
        (1, b"alpha", [2, 0, 0, 0, 1, 1]),
        (6, b"bravo", [2, 0, 0, 0, 1, 6]),
        (11, b"charlie", [2, 0, 0, 0, 1, 11]),
        (36, b"delta", [2, 0, 0, 0, 1, 36]),
    ];

    #[derive(Default)]
    struct Script {
        refused: Vec<u8>,
        unsent: bool,
        tuned: Vec<u8>,
        sent: Vec<Vec<u8>>,
        inbound: VecDeque<(Vec<u8>, bool)>,
    }

    impl Air for Script {
        fn tune(&mut self, channel: u8) -> bool {
            if self.refused.contains(&channel) {
                return false;
            }
            self.tuned.push(channel);
            true
        }

        fn transmit(&mut self, frame: &[u8]) -> bool {
            if self.unsent {
                return false;
            }
            self.sent.push(frame.to_vec());
            true
        }
    }

    impl Wire for Script {
        fn take(&mut self) -> Option<Inbound> {
            let (data, fcs_error) = self.inbound.pop_front()?;
            Some(Inbound {
                data,
                channel: 6,
                rssi: -50,
                fcs_error,
            })
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Stack(Vec<u8>),
        Frame(FrameKind, Vec<u8>),
        Ethernet(Vec<u8>),
        Carrier(bool),
    }

    #[derive(Default)]
    struct Capture(Vec<Event>);

    impl Sink for Capture {
        fn stack(&mut self, message: &Message<'_>) {
            let mut bytes = [0u8; MAX_BYTES];
            let length = message.encode(&mut bytes);
            self.0.push(Event::Stack(bytes[..length].to_vec()));
        }

        fn frame(&mut self, kind: FrameKind, _channel: u8, _rssi: i8, data: &[u8]) {
            self.0.push(Event::Frame(kind, data.to_vec()));
        }

        fn ethernet(&mut self, frame: &[u8]) {
            self.0.push(Event::Ethernet(frame.to_vec()));
        }

        fn carrier(&mut self, up: bool) {
            self.0.push(Event::Carrier(up));
        }
    }

    fn stack(message: Message<'_>) -> Event {
        let mut sink = Capture::default();
        sink.stack(&message);
        sink.0.remove(0)
    }

    fn session() -> Rig<Script> {
        Rig::new(Script::default(), STATION)
    }

    fn key(kind: KeyKind, index: u8, key: [u8; 16]) -> Message<'static> {
        Message::InstallKey(InstallKey {
            kind,
            index,
            address: BSSID,
            key,
        })
    }

    fn bind(open: bool) -> Message<'static> {
        Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open,
        })
    }

    fn connected(session: &mut Rig<Script>, sink: &mut Capture) {
        session.command(sink, &bind(false), 0);
        session.command(sink, &key(KeyKind::Pairwise, 0, TK), 0);
        session.command(sink, &key(KeyKind::Group, 1, GTK), 0);
        session.command(sink, &Message::Authorize(true), 0);
        sink.0.clear();
    }

    fn open_link(session: &mut Rig<Script>, sink: &mut Capture) {
        session.command(sink, &bind(true), 0);
        session.command(sink, &Message::Authorize(true), 0);
    }

    fn ethernet(destination: Address, source: Address, ethertype: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = destination.to_vec();
        out.extend(source);
        out.extend(ethertype.to_be_bytes());
        out.extend(payload);
        out
    }

    fn from_access_point(ethernet: &[u8]) -> Vec<u8> {
        let mut frame = vec![0u8; 400];
        let length =
            from_ethernet(&mut frame, Direction::FromAccessPoint, BSSID, ethernet, 3).unwrap();
        frame.truncate(length);
        frame
    }

    fn seal(cipher: &mut Ccmp, frame: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; frame.len() + 16];
        let length = cipher.encrypt(frame, &mut out).unwrap();
        out.truncate(length);
        out
    }

    fn management(subtype: u8, receiver: Address) -> Vec<u8> {
        let mut frame = vec![0u8; 40];
        Header::management(subtype, receiver, BSSID, BSSID)
            .write(&mut frame)
            .unwrap();
        frame
    }

    fn group_frame(key_id: u8, cipher: &mut Ccmp, body: &[u8]) -> Vec<u8> {
        let mut plain = vec![0u8; 400];
        let length = from_ethernet(
            &mut plain,
            Direction::FromAccessPoint,
            BSSID,
            &ethernet([0xff; 6], BSSID, 0x0806, body),
            4,
        )
        .unwrap();
        let mut frame = seal(cipher, &plain[..length]);
        frame[24 + 3] |= key_id << 6;
        frame
    }

    #[test]
    fn a_scan_dwells_on_each_channel_probes_it_and_reports_done_after_the_last() {
        let mut session = session();
        let mut sink = Capture::default();
        session.command(
            &mut sink,
            &Message::Scan(Scan {
                channel: 0,
                dwell_ms: 40,
            }),
            1000,
        );
        assert_eq!(session.air().tuned, [1]);
        assert_eq!(session.deadline(), Some(1040));
        session.tick(&mut sink, 1039);
        assert_eq!(session.air().tuned, [1]);
        for step in 1..13 {
            session.tick(&mut sink, 1000 + 40 * step);
        }
        assert_eq!(session.air().tuned, (1..=13).collect::<Vec<u8>>());
        assert!(sink.0.is_empty());
        session.tick(&mut sink, 1000 + 40 * 13);
        assert_eq!(sink.0, [Event::Stack(vec![3])]);
        assert_eq!(session.deadline(), None);
        let probes = session
            .air()
            .sent
            .iter()
            .filter(|frame| Header::parse(frame).unwrap().0.subtype == SUBTYPE_PROBE_REQUEST)
            .count();
        assert_eq!(probes, 13);
    }

    #[test]
    fn a_scan_that_tunes_no_channel_is_refused_and_still_reports_done() {
        let mut session = session();
        session.air().refused = (1..=13).collect();
        let mut sink = Capture::default();
        session.command(
            &mut sink,
            &Message::Scan(Scan {
                channel: 0,
                dwell_ms: 40,
            }),
            0,
        );
        assert_eq!(
            sink.0,
            [
                stack(Message::Failed(Refusal::NoChannel)),
                stack(Message::ScanDone)
            ]
        );
        session.command(&mut sink, &Message::SetChannel(6), 0);
        assert_eq!(sink.0[2], stack(Message::Failed(Refusal::NoChannel)));
    }

    #[test]
    fn a_second_scan_or_a_channel_change_during_a_sweep_is_refused_as_busy() {
        let mut session = session();
        let mut sink = Capture::default();
        let scan = Message::Scan(Scan {
            channel: 0,
            dwell_ms: 40,
        });
        session.command(&mut sink, &scan, 0);
        session.command(&mut sink, &scan, 0);
        session.command(&mut sink, &Message::SetChannel(6), 0);
        assert_eq!(
            sink.0,
            [
                stack(Message::Failed(Refusal::Busy)),
                stack(Message::Failed(Refusal::Busy))
            ]
        );
    }

    #[test]
    fn management_frames_to_this_station_or_broadcast_reach_the_stack_and_strangers_and_fcs_errors_do_not()
     {
        let mut session = session();
        let mut sink = Capture::default();
        let beacon = management(SUBTYPE_BEACON, [0xff; 6]);
        let direct = management(SUBTYPE_BEACON, STATION);
        let other = management(SUBTYPE_BEACON, [2, 0, 0, 0, 0, 9]);
        let inbound = &mut session.air().inbound;
        inbound.push_back((beacon.clone(), false));
        inbound.push_back((other, false));
        inbound.push_back((direct.clone(), false));
        inbound.push_back((beacon.clone(), true));
        session.pump(&mut sink);
        assert_eq!(
            sink.0,
            [
                Event::Frame(FrameKind::Management, beacon),
                Event::Frame(FrameKind::Management, direct)
            ]
        );
    }

    #[test]
    fn keys_are_refused_before_a_bind_and_a_group_index_above_three_has_no_slot() {
        let mut session = session();
        let mut sink = Capture::default();
        session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
        assert_eq!(sink.0, [stack(Message::Failed(Refusal::NotBound))]);
        sink.0.clear();
        session.command(&mut sink, &bind(false), 0);
        session.command(&mut sink, &key(KeyKind::Group, 0, GTK), 0);
        session.command(&mut sink, &key(KeyKind::Group, 4, GTK), 0);
        session.command(&mut sink, &key(KeyKind::Group, 9, GTK), 0);
        session.command(&mut sink, &key(KeyKind::Group, 3, GTK), 0);
        assert_eq!(
            sink.0,
            [
                stack(Message::Failed(Refusal::NoKeySlot)),
                stack(Message::Failed(Refusal::NoKeySlot))
            ]
        );
    }

    #[test]
    fn carrier_needs_authorization_and_a_key_and_drops_when_keys_or_binding_go() {
        let mut session = session();
        let mut sink = Capture::default();
        session.command(&mut sink, &Message::Authorize(true), 0);
        session.command(&mut sink, &bind(false), 0);
        session.command(&mut sink, &Message::Authorize(true), 0);
        assert!(sink.0.is_empty());
        session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
        session.command(&mut sink, &Message::Authorize(true), 0);
        assert_eq!(sink.0, [Event::Carrier(true)]);
        session.command(&mut sink, &Message::RemoveKeys, 0);
        assert_eq!(sink.0[1], Event::Carrier(false));
        assert!(!session.carrier());
        session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
        session.command(&mut sink, &Message::Authorize(true), 0);
        session.command(&mut sink, &Message::Unbind, 0);
        assert_eq!(sink.0[3], Event::Carrier(false));
    }

    #[test]
    fn per_ieee_802_11i_eapol_is_clear_before_a_pairwise_key_and_protected_after() {
        let mut session = session();
        let mut sink = Capture::default();
        session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
        assert_eq!(sink.0, [stack(Message::Failed(Refusal::NotBound))]);
        session.command(&mut sink, &bind(false), 0);
        session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
        let clear = session.air().sent.remove(0);
        assert_eq!(Header::parse(&clear).unwrap().0.flags & FLAG_PROTECTED, 0);
        session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
        session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
        let sealed = session.air().sent.remove(0);
        assert_ne!(Header::parse(&sealed).unwrap().0.flags & FLAG_PROTECTED, 0);
        let mut plain = vec![0u8; sealed.len()];
        let length = Ccmp::new(TK).decrypt(&sealed, &mut plain).unwrap();
        assert_eq!(plain[..22], clear[..22]);
        assert_eq!(plain[24..length], clear[24..]);
    }

    #[test]
    fn unprotected_eapol_from_the_bound_access_point_reaches_the_stack_and_other_data_does_not() {
        let mut session = session();
        let mut sink = Capture::default();
        session.command(&mut sink, &bind(false), 0);
        let eapol = from_access_point(&ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[9, 8, 7, 6]));
        let ip = from_access_point(&ethernet(STATION, BSSID, 0x0800, &[9, 8, 7, 6]));
        session.air().inbound.push_back((ip, false));
        session.air().inbound.push_back((eapol, false));
        session.pump(&mut sink);
        assert_eq!(sink.0, [Event::Frame(FrameKind::Eapol, vec![9, 8, 7, 6])]);
        let mut stranger = from_access_point(&ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[1]));
        stranger[10..16].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        session.air().inbound.push_back((stranger, false));
        session.pump(&mut sink);
        assert_eq!(sink.0.len(), 1);
    }

    #[test]
    fn uplink_frames_seal_under_the_pairwise_key_with_a_fresh_packet_number_and_drop_before_keys() {
        let mut session = session();
        let mut sink = Capture::default();
        session.ethernet(&ethernet(BSSID, STATION, 0x0800, b"early"));
        assert!(session.air().sent.is_empty());
        connected(&mut session, &mut sink);
        let payload = ethernet(BSSID, STATION, 0x0800, b"hello access point");
        session.ethernet(&payload);
        session.ethernet(&payload);
        let sent = session.air().sent.clone();
        assert_eq!(sent.len(), 2);
        assert_ne!(sent[0], sent[1]);
        let mut receiver = Ccmp::new(TK);
        for frame in &sent {
            let mut plain = vec![0u8; frame.len()];
            let length = receiver.decrypt(frame, &mut plain).unwrap();
            let mut back = vec![0u8; 100];
            let length =
                to_ethernet(&plain[..length], Direction::ToAccessPoint, &mut back).unwrap();
            assert_eq!(&back[..length], &payload[..]);
        }
    }

    #[test]
    fn a_replayed_or_wrongly_keyed_protected_frame_never_reaches_the_stack() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        let body = ethernet(STATION, BSSID, 0x0800, b"payload");
        let mut access_point = Ccmp::new(TK);
        let good = seal(&mut access_point, &from_access_point(&body));
        let forged = seal(&mut Ccmp::new([1; 16]), &from_access_point(&body));
        for frame in [&good, &good, &forged] {
            session.air().inbound.push_back((frame.clone(), false));
        }
        session.pump(&mut sink);
        assert_eq!(sink.0, [Event::Ethernet(body)]);
    }

    #[test]
    fn protected_data_is_dropped_while_carrier_is_down() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        session.command(&mut sink, &Message::Authorize(false), 0);
        sink.0.clear();
        let body = ethernet(STATION, BSSID, 0x0800, b"payload");
        let frame = seal(&mut Ccmp::new(TK), &from_access_point(&body));
        session.air().inbound.push_back((frame, false));
        session.pump(&mut sink);
        assert!(sink.0.is_empty());
    }

    #[test]
    fn protected_eapol_reaches_the_stack_before_authorization() {
        let mut session = session();
        let mut sink = Capture::default();
        session.command(&mut sink, &bind(false), 0);
        session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
        let body = ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[3, 3, 3]);
        let frame = seal(&mut Ccmp::new(TK), &from_access_point(&body));
        session.air().inbound.push_back((frame, false));
        session.pump(&mut sink);
        assert_eq!(sink.0, [Event::Frame(FrameKind::Eapol, vec![3, 3, 3])]);
    }

    #[test]
    fn group_data_opens_under_the_key_its_key_id_selects_and_drops_replays() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        let mut access_point = Ccmp::new(GTK);
        let first = group_frame(1, &mut access_point, b"one");
        let second = group_frame(1, &mut access_point, b"two");
        let wrong_slot = group_frame(2, &mut Ccmp::new(GTK), b"slot");
        for frame in [&first, &first, &second, &wrong_slot] {
            session.air().inbound.push_back((frame.clone(), false));
        }
        session.pump(&mut sink);
        let delivered: Vec<_> = sink
            .0
            .iter()
            .map(|event| match event {
                Event::Ethernet(frame) => frame[14..].to_vec(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(delivered, [b"one".to_vec(), b"two".to_vec()]);
    }

    #[test]
    fn a_group_rekey_replaces_the_key_and_resets_the_replay_window() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        let first = group_frame(1, &mut Ccmp::new(GTK), b"old");
        session.air().inbound.push_back((first.clone(), false));
        session.pump(&mut sink);
        session.command(&mut sink, &key(KeyKind::Group, 1, [7; 16]), 0);
        let renewed = group_frame(1, &mut Ccmp::new([7; 16]), b"new");
        session.air().inbound.push_back((first, false));
        session.air().inbound.push_back((renewed, false));
        session.pump(&mut sink);
        assert_eq!(sink.0.len(), 2);
        assert!(matches!(&sink.0[1], Event::Ethernet(frame) if &frame[14..] == b"new"));
    }

    #[test]
    fn per_ieee_802_11w_a_broadcast_deauthentication_needs_a_valid_tag_and_a_newer_packet_number() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        session.command(&mut sink, &key(KeyKind::Integrity, 4, IGTK), 0);
        let mut plain = management(SUBTYPE_DEAUTHENTICATION, [0xff; 6]);
        plain.truncate(26);
        plain[24..26].copy_from_slice(&3u16.to_le_bytes());
        let good = bip::protect(&plain, 4, 5, &IGTK).unwrap();
        let forged = bip::protect(&plain, 4, 6, &[0; 16]).unwrap();
        let stale = bip::protect(&plain, 4, 5, &IGTK).unwrap();
        for frame in [&good, &forged, &stale] {
            session.air().inbound.push_back((frame.clone(), false));
        }
        session.pump(&mut sink);
        assert_eq!(
            sink.0,
            [Event::Frame(FrameKind::ProtectedManagement, plain)]
        );
    }

    #[test]
    fn per_ieee_802_11w_an_unprotected_deauthentication_is_dropped_once_the_integrity_key_exists() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        sink.0.clear();
        let plain = management(SUBTYPE_DEAUTHENTICATION, STATION);
        session.air().inbound.push_back((plain.clone(), false));
        session.pump(&mut sink);
        assert_eq!(sink.0, [Event::Frame(FrameKind::Management, plain.clone())]);
        sink.0.clear();
        session.command(&mut sink, &key(KeyKind::Integrity, 4, IGTK), 0);
        sink.0.clear();
        session.air().inbound.push_back((plain, false));
        session.pump(&mut sink);
        assert!(sink.0.is_empty());
    }

    #[test]
    fn protected_unicast_management_goes_out_sealed_and_comes_back_opened() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        let action = management(SUBTYPE_ACTION, BSSID);
        session.frame(&mut sink, FrameKind::ProtectedManagement, &action);
        let sealed = session.air().sent.remove(0);
        let mut plain = vec![0u8; sealed.len()];
        let length = Ccmp::new(TK).decrypt(&sealed, &mut plain).unwrap();
        assert_eq!(&plain[..length], &action[..]);
        let mut from_ap = management(SUBTYPE_ACTION, STATION);
        from_ap[10..16].copy_from_slice(&BSSID);
        let reply = seal(&mut Ccmp::new(TK), &from_ap);
        session.air().inbound.push_back((reply, false));
        session.pump(&mut sink);
        assert_eq!(
            sink.0,
            [Event::Frame(FrameKind::ProtectedManagement, from_ap)]
        );
    }

    #[test]
    fn a_frame_the_radio_refuses_to_send_is_reported_as_a_transmit_refusal() {
        let mut session = session();
        let mut sink = Capture::default();
        session.air().unsent = true;
        session.frame(
            &mut sink,
            FrameKind::Management,
            &management(SUBTYPE_BEACON, BSSID),
        );
        session.command(&mut sink, &bind(false), 0);
        session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
        assert_eq!(
            sink.0,
            [
                stack(Message::Failed(Refusal::Transmit)),
                stack(Message::Failed(Refusal::Transmit))
            ]
        );
        assert!(session.air().sent.is_empty());
    }

    #[test]
    fn an_open_link_raises_carrier_without_keys_and_sends_data_unprotected() {
        let mut session = session();
        let mut sink = Capture::default();
        open_link(&mut session, &mut sink);
        assert_eq!(sink.0, [Event::Carrier(true)]);
        sink.0.clear();
        let body = ethernet(STATION, BSSID, 0x0800, b"payload");
        session
            .air()
            .inbound
            .push_back((from_access_point(&body), false));
        session.pump(&mut sink);
        assert_eq!(sink.0, [Event::Ethernet(body)]);
        session.ethernet(&ethernet(BSSID, STATION, 0x0800, b"up"));
        let sent = session.air().sent.last().cloned().unwrap();
        assert_eq!(sent[1] & FLAG_PROTECTED, 0);
    }

    #[test]
    fn a_protected_link_refuses_unprotected_data() {
        let mut session = session();
        let mut sink = Capture::default();
        connected(&mut session, &mut sink);
        let body = ethernet(STATION, BSSID, 0x0800, b"payload");
        session
            .air()
            .inbound
            .push_back((from_access_point(&body), false));
        session.pump(&mut sink);
        assert!(sink.0.is_empty());
    }

    fn beacon(ssid: &[u8], bssid: Address, channel: u8) -> Vec<u8> {
        let mut frame = vec![0u8; 256];
        let length = write_beacon(
            &mut frame,
            &Advertisement {
                bssid,
                timestamp: 0,
                interval: 100,
                capability: CAPABILITY_ESS,
                ssid,
                rates: &RATES,
                channel,
                rsn: None,
                hash_to_element: false,
            },
            0,
        )
        .unwrap();
        frame.truncate(length);
        frame
    }

    #[derive(Default)]
    struct Ether {
        tuned: Vec<u8>,
        heard: VecDeque<(u8, Vec<u8>)>,
    }

    impl Air for Ether {
        fn tune(&mut self, channel: u8) -> bool {
            self.tuned.push(channel);
            for (number, ssid, bssid) in NETWORKS {
                if number == channel {
                    self.heard
                        .push_back((channel, beacon(ssid, bssid, channel)));
                }
            }
            true
        }

        fn transmit(&mut self, _frame: &[u8]) -> bool {
            true
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Heard {
        Frame(u8, Vec<u8>),
        Done,
        Refused,
    }

    #[derive(Default)]
    struct Log(Vec<Heard>);

    impl Sink for Log {
        fn stack(&mut self, message: &Message<'_>) {
            match message {
                Message::ScanDone => self.0.push(Heard::Done),
                Message::Failed(_) => self.0.push(Heard::Refused),
                _ => {}
            }
        }

        fn frame(&mut self, kind: FrameKind, channel: u8, _rssi: i8, data: &[u8]) {
            if matches!(kind, FrameKind::Management) {
                self.0.push(Heard::Frame(channel, data.to_vec()));
            }
        }

        fn ethernet(&mut self, _frame: &[u8]) {}

        fn carrier(&mut self, _up: bool) {}
    }

    #[test]
    fn a_scan_lists_each_beaconing_network_once_on_its_channel_and_ends_with_a_report() {
        let mut session = Session::new(STATION, SWEEP, Cipher::Software);
        let mut air = Ether::default();
        let mut log = Log::default();
        let mut station = Station::new(STATION);
        let mut actions = Vec::new();
        station.scan(0, &mut actions);
        let Some(Action::Scan(scan)) = actions.pop() else {
            panic!("the station asked for no sweep");
        };
        session.command(&mut air, &mut log, &Message::Scan(scan), 0);
        let mut now = 0;
        while !log.0.contains(&Heard::Done) {
            now += 1;
            assert!(now < 1_000, "the sweep never ended");
            session.tick(&mut air, &mut log, now);
            while let Some((channel, data)) = air.heard.pop_front() {
                session.receive(
                    &mut log,
                    &Received {
                        data: &data,
                        channel,
                        rssi: -40,
                        fcs_error: false,
                        decrypted: false,
                    },
                );
            }
        }
        for heard in log.0 {
            match heard {
                Heard::Frame(channel, data) => {
                    station.management(&data, channel, -40, &mut actions);
                }
                Heard::Done => station.scan_done(&mut actions),
                Heard::Refused => panic!("the radio refused a channel it was given"),
            }
        }
        let found: Vec<(u8, Vec<u8>)> = station
            .results()
            .iter()
            .map(|entry| (entry.channel, entry.ssid.clone()))
            .collect();
        assert_eq!(
            found,
            [
                (1, b"alpha".to_vec()),
                (6, b"bravo".to_vec()),
                (11, b"charlie".to_vec()),
                (36, b"delta".to_vec()),
            ]
        );
        assert_eq!(air.tuned, [1, 6, 11, 36]);
        assert_eq!(
            session.take_scan_report(),
            Some(ScanReport {
                channels: 4,
                frames: 4,
                networks: 4,
            })
        );
    }

    #[derive(Default)]
    struct Slots {
        offload: Option<bool>,
        tuned: u32,
        installed: Vec<(KeyKind, u8)>,
        refuse: bool,
        cleared: u32,
        bound: u32,
        unbound: u32,
        sent: Vec<Vec<u8>>,
    }

    impl Air for Slots {
        fn tune(&mut self, _: u8) -> bool {
            self.tuned += 1;
            true
        }

        fn transmit(&mut self, frame: &[u8]) -> bool {
            self.sent.push(frame.to_vec());
            true
        }

        fn offload_scan(&mut self, _: &Scan) -> Option<Result<(), Refusal>> {
            self.offload
                .map(|accept| accept.then_some(()).ok_or(Refusal::Busy))
        }

        fn install_key(&mut self, key: &InstallKey) -> Result<(), Refusal> {
            if self.refuse {
                return Err(Refusal::NoKeySlot);
            }
            self.installed.push((key.kind, key.index));
            Ok(())
        }

        fn remove_keys(&mut self) {
            self.cleared += 1;
        }

        fn bind(&mut self, _: &Bind) -> Result<(), Refusal> {
            self.bound += 1;
            Ok(())
        }

        fn unbind(&mut self) {
            self.unbound += 1;
        }
    }

    #[derive(Default)]
    struct Upcalls {
        ethernet: Vec<Vec<u8>>,
        refusals: Vec<Refusal>,
        frames: Vec<FrameKind>,
        scan_done: u32,
    }

    impl Sink for Upcalls {
        fn stack(&mut self, message: &Message<'_>) {
            match message {
                Message::Failed(refusal) => self.refusals.push(*refusal),
                Message::ScanDone => self.scan_done += 1,
                _ => {}
            }
        }

        fn frame(&mut self, kind: FrameKind, _: u8, _: i8, _: &[u8]) {
            self.frames.push(kind);
        }

        fn ethernet(&mut self, frame: &[u8]) {
            self.ethernet.push(frame.to_vec());
        }

        fn carrier(&mut self, _: bool) {}
    }

    fn joined_with(cipher: Cipher) -> (Session, Slots, Upcalls) {
        let mut session = Session::new(STATION, BAND_2GHZ, cipher);
        let mut air = Slots::default();
        let mut sink = Upcalls::default();
        for message in [
            bind(false),
            key(KeyKind::Pairwise, 0, TK),
            key(KeyKind::Group, 1, GTK),
            key(KeyKind::Integrity, 4, IGTK),
            Message::Authorize(true),
        ] {
            session.command(&mut air, &mut sink, &message, 0);
        }
        (session, air, sink)
    }

    fn joined() -> (Session, Slots, Upcalls) {
        joined_with(Cipher::Hardware)
    }

    #[test]
    fn the_hardware_cipher_installs_pairwise_and_group_keys_and_keeps_integrity_in_software() {
        let (session, air, sink) = joined();
        assert_eq!(air.installed, [(KeyKind::Pairwise, 0), (KeyKind::Group, 1)]);
        assert_eq!(air.bound, 1);
        assert!(session.carrier());
        assert!(sink.refusals.is_empty());
    }

    #[test]
    fn a_refused_key_slot_is_reported_as_no_key_slot_and_raises_no_carrier() {
        let mut session = Session::new(STATION, BAND_2GHZ, Cipher::Hardware);
        let mut air = Slots {
            refuse: true,
            ..Slots::default()
        };
        let mut sink = Upcalls::default();
        for message in [
            bind(false),
            key(KeyKind::Pairwise, 0, TK),
            Message::Authorize(true),
        ] {
            session.command(&mut air, &mut sink, &message, 0);
        }
        assert_eq!(sink.refusals, [Refusal::NoKeySlot]);
        assert!(!session.carrier());
    }

    #[test]
    fn per_ieee_802_11_ccmp_a_protected_transmit_carries_a_counting_packet_number_header() {
        let (mut session, mut air, _) = joined();
        let plain = ethernet(BSSID, STATION, 0x0800, &PAYLOAD);
        session.ethernet(&mut air, &plain);
        session.ethernet(&mut air, &plain);
        let [first, second] = &air.sent[..] else {
            panic!("two frames expected");
        };
        let mut unprotected = [0u8; 128];
        let length =
            from_ethernet(&mut unprotected, Direction::ToAccessPoint, BSSID, &plain, 0).unwrap();
        assert_eq!(first.len(), length + 8);
        assert_eq!(first[1] & FLAG_PROTECTED, FLAG_PROTECTED);
        assert_eq!(&first[24..32], &[1, 0, 0, 0x20, 0, 0, 0, 0]);
        assert_eq!(&second[24..32], &[2, 0, 0, 0x20, 0, 0, 0, 0]);
        assert_eq!(&first[32..], &unprotected[24..length]);
    }

    #[test]
    fn a_frame_the_radio_decrypted_is_delivered_and_an_undecrypted_protected_one_is_dropped() {
        let (mut session, _, mut sink) = joined();
        let mut buffer = [0u8; 128];
        let length = from_ethernet(
            &mut buffer,
            Direction::FromAccessPoint,
            BSSID,
            &ethernet(STATION, [0x02, 0, 0, 0, 0, 0x09], 0x0800, &PAYLOAD),
            5,
        )
        .unwrap();
        let mut received = Received {
            data: &buffer[..length],
            channel: 6,
            rssi: -40,
            fcs_error: false,
            decrypted: true,
        };
        session.receive(&mut sink, &received);
        assert_eq!(sink.ethernet.len(), 1);
        assert_eq!(&sink.ethernet[0][ETHERNET_HEADER..], &PAYLOAD);
        let mut protected = buffer;
        protected[1] |= FLAG_PROTECTED;
        received.data = &protected[..length];
        received.decrypted = false;
        session.receive(&mut sink, &received);
        assert_eq!(sink.ethernet.len(), 1);
    }

    #[test]
    fn removing_keys_clears_the_radio_slots_and_unbinding_unbinds_the_radio() {
        let (mut session, mut air, mut sink) = joined();
        session.command(&mut air, &mut sink, &Message::RemoveKeys, 0);
        assert_eq!(air.cleared, 1);
        assert!(!session.carrier());
        session.command(&mut air, &mut sink, &Message::Unbind, 0);
        assert_eq!((air.cleared, air.unbound), (2, 1));
    }

    #[test]
    fn firmware_cipher_flags_a_frame_protected_and_leaves_the_ccmp_header_to_the_radio() {
        let (mut session, mut air, _) = joined_with(Cipher::Firmware);
        let plain = ethernet(BSSID, STATION, 0x0800, &PAYLOAD);
        session.ethernet(&mut air, &plain);
        let [sent] = &air.sent[..] else {
            panic!("one frame expected");
        };
        let mut unprotected = [0u8; 128];
        let length =
            from_ethernet(&mut unprotected, Direction::ToAccessPoint, BSSID, &plain, 0).unwrap();
        assert_eq!(sent.len(), length);
        assert_eq!(sent[1] & FLAG_PROTECTED, FLAG_PROTECTED);
        assert_eq!(&sent[24..], &unprotected[24..length]);
        assert_eq!(air.installed, [(KeyKind::Pairwise, 0), (KeyKind::Group, 1)]);
    }

    #[test]
    fn an_offloaded_scan_tunes_nothing_refuses_overlap_as_busy_and_reports_done_once() {
        let mut session = Session::new(STATION, BAND_2GHZ, Cipher::Firmware);
        let mut air = Slots {
            offload: Some(true),
            ..Slots::default()
        };
        let mut sink = Upcalls::default();
        let scan = Message::Scan(Scan {
            channel: 0,
            dwell_ms: 50,
        });
        session.command(&mut air, &mut sink, &scan, 0);
        session.command(&mut air, &mut sink, &scan, 0);
        assert_eq!(air.tuned, 0);
        assert_eq!(sink.refusals, [Refusal::Busy]);
        session.offloaded_scan_done(&mut sink, true);
        session.offloaded_scan_done(&mut sink, true);
        assert_eq!(sink.scan_done, 1);
        session.command(&mut air, &mut sink, &scan, 0);
        session.offloaded_scan_done(&mut sink, false);
        assert_eq!(sink.scan_done, 2);
        assert_eq!(sink.refusals, [Refusal::Busy, Refusal::NoChannel]);
    }

    enum Upcall {
        Stack(Vec<u8>),
        Frame(FrameKind, u8, i8, Vec<u8>),
        Ethernet(Vec<u8>),
        Carrier(bool),
    }

    #[derive(Default)]
    struct Collector(Vec<Upcall>);

    impl Sink for Collector {
        fn stack(&mut self, message: &Message<'_>) {
            let mut bytes = [0u8; MAX_BYTES];
            let length = message.encode(&mut bytes);
            self.0.push(Upcall::Stack(bytes[..length].to_vec()));
        }

        fn frame(&mut self, kind: FrameKind, channel: u8, rssi: i8, data: &[u8]) {
            self.0
                .push(Upcall::Frame(kind, channel, rssi, data.to_vec()));
        }

        fn ethernet(&mut self, frame: &[u8]) {
            self.0.push(Upcall::Ethernet(frame.to_vec()));
        }

        fn carrier(&mut self, up: bool) {
            self.0.push(Upcall::Carrier(up));
        }
    }

    struct Medium {
        access_points: Vec<AccessPoint>,
        channel: u8,
        inbound: VecDeque<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    impl Air for Medium {
        fn tune(&mut self, channel: u8) -> bool {
            self.channel = channel;
            (1..=13).contains(&channel)
        }

        fn transmit(&mut self, frame: &[u8]) -> bool {
            self.sent.push(frame.to_vec());
            let Ok((header, _)) = Header::parse(frame) else {
                return false;
            };
            let probe = header.kind == TYPE_MANAGEMENT && header.subtype == SUBTYPE_PROBE_REQUEST;
            let channel = self.channel;
            for point in &mut self.access_points {
                if point.network().channel != channel {
                    continue;
                }
                if probe {
                    self.inbound.push_back(point.beacon());
                } else if header.address1 == point.bssid || header.address1 == BROADCAST {
                    let mut replies = Vec::new();
                    point.receive(frame, &mut replies);
                    self.inbound.extend(replies);
                }
            }
            true
        }
    }

    impl Wire for Medium {
        fn take(&mut self) -> Option<Inbound> {
            Some(Inbound {
                data: self.inbound.pop_front()?,
                channel: self.channel,
                rssi: -42,
                fcs_error: false,
            })
        }
    }

    struct Bench {
        station: Station,
        session: Rig<Medium>,
        sink: Collector,
        carrier: Vec<bool>,
        ethernet: Vec<Vec<u8>>,
        refusals: Vec<Vec<u8>>,
        now: u64,
    }

    fn secrets(seed: u8) -> Secrets {
        Secrets {
            anonce: [seed; 32],
            gtk: [seed + 1; 16],
            sae: [seed + 2; 96],
        }
    }

    fn entropy() -> Entropy {
        Entropy {
            snonce: [0x33; 32],
            sae: [0x44; 96],
        }
    }

    impl Bench {
        fn new() -> Self {
            let medium = Medium {
                access_points: vec![
                    AccessPoint::new(BSSID, SSID, 6, PASSPHRASE, Akm::Psk, -42, secrets(0x11)),
                    AccessPoint::new(
                        BSSID_SAE,
                        b"simwpa3",
                        11,
                        PASSPHRASE,
                        Akm::Sae,
                        -55,
                        secrets(0x21),
                    ),
                ],
                channel: 0,
                inbound: VecDeque::new(),
                sent: Vec::new(),
            };
            Self {
                station: Station::new(STATION),
                session: Rig::new(medium, STATION),
                sink: Collector::default(),
                carrier: Vec::new(),
                ethernet: Vec::new(),
                refusals: Vec::new(),
                now: 0,
            }
        }

        fn apply(&mut self, action: Action) {
            let now = self.now;
            match action {
                Action::Scan(scan) => {
                    self.session
                        .command(&mut self.sink, &Message::Scan(scan), now)
                }
                Action::SetChannel(channel) => {
                    self.session
                        .command(&mut self.sink, &Message::SetChannel(channel), now);
                }
                Action::Management(frame) => {
                    self.session
                        .frame(&mut self.sink, FrameKind::Management, &frame);
                }
                Action::ProtectedManagement(frame) => {
                    self.session
                        .frame(&mut self.sink, FrameKind::ProtectedManagement, &frame);
                }
                Action::Eapol(frame) => {
                    self.session.frame(&mut self.sink, FrameKind::Eapol, &frame)
                }
                Action::Bind(bind) => {
                    self.session
                        .command(&mut self.sink, &Message::Bind(bind), now)
                }
                Action::InstallKey(key) => {
                    self.session
                        .command(&mut self.sink, &Message::InstallKey(key), now);
                }
                Action::Authorize(open) => {
                    self.session
                        .command(&mut self.sink, &Message::Authorize(open), now);
                }
                Action::RemoveKeys => {
                    self.session
                        .command(&mut self.sink, &Message::RemoveKeys, now)
                }
                Action::Unbind => self.session.command(&mut self.sink, &Message::Unbind, now),
            }
        }

        fn deliver(&mut self, upcall: Upcall, actions: &mut Vec<Action>) {
            match upcall {
                Upcall::Stack(bytes) => match Message::decode(&bytes) {
                    Some(Message::ScanDone) => self.station.scan_done(actions),
                    Some(Message::Failed(_)) => self.refusals.push(bytes),
                    _ => {}
                },
                Upcall::Frame(FrameKind::Management, channel, rssi, data) => {
                    self.station.management(&data, channel, rssi, actions);
                }
                Upcall::Frame(FrameKind::Eapol, _, _, data) => self.station.eapol(&data, actions),
                Upcall::Frame(FrameKind::ProtectedManagement, _, _, data) => {
                    self.station.protected_management(&data, actions);
                }
                Upcall::Ethernet(frame) => self.ethernet.push(frame),
                Upcall::Carrier(up) => self.carrier.push(up),
            }
        }

        fn run(&mut self, mut actions: Vec<Action>) {
            while !actions.is_empty() {
                for action in actions.drain(..) {
                    self.apply(action);
                }
                loop {
                    self.session.pump(&mut self.sink);
                    let upcalls = take(&mut self.sink.0);
                    for upcall in upcalls {
                        self.deliver(upcall, &mut actions);
                    }
                    if !actions.is_empty() {
                        break;
                    }
                    let Some(deadline) = self.session.deadline() else {
                        break;
                    };
                    self.now = deadline;
                    self.session.tick(&mut self.sink, deadline);
                }
            }
        }

        fn connect(&mut self) {
            let mut actions = Vec::new();
            self.station
                .connect(SSID, PASSPHRASE, entropy(), self.now, &mut actions)
                .unwrap();
            self.run(actions);
        }
    }

    fn arp_request(target: [u8; 4]) -> Vec<u8> {
        let mut frame = vec![0u8; 60];
        frame[0..6].fill(0xff);
        frame[6..12].copy_from_slice(&STATION);
        frame[12..14].copy_from_slice(&[0x08, 0x06]);
        frame[14..20].copy_from_slice(&[0, 1, 8, 0, 6, 4]);
        frame[20..22].copy_from_slice(&[0, 1]);
        frame[22..28].copy_from_slice(&STATION);
        frame[28..32].copy_from_slice(&[10, 0, 2, 15]);
        frame[38..42].copy_from_slice(&target);
        frame
    }

    #[test]
    fn a_scan_over_the_air_lists_each_simulated_network_on_its_channel_with_its_security() {
        let mut bench = Bench::new();
        let mut actions = Vec::new();
        bench.station.scan(bench.now, &mut actions);
        bench.run(actions);
        let mut found: Vec<_> = bench
            .station
            .results()
            .iter()
            .map(|entry| {
                (
                    entry.ssid.clone(),
                    entry.channel,
                    entry.security,
                    entry.bssid,
                )
            })
            .collect();
        found.sort_by_key(|entry| entry.1);
        assert_eq!(
            found,
            [
                (b"simnet".to_vec(), 6, Security::Wpa2Personal, BSSID),
                (b"simwpa3".to_vec(), 11, Security::Wpa3Personal, BSSID_SAE),
            ]
        );
        assert!(bench.refusals.is_empty());
        assert_eq!(bench.now, 13 * u64::from(SCAN_DWELL_MS));
    }

    #[test]
    fn per_ieee_802_11i_a_wpa2_psk_four_way_handshake_raises_carrier_and_associates() {
        let mut bench = Bench::new();
        bench.connect();
        assert_eq!(bench.station.status(), Status::Connected);
        assert_eq!(bench.carrier, [true]);
        assert!(bench.refusals.is_empty());
        assert!(bench.session.carrier());
        assert!(bench.session.air().access_points[0].associated());
    }

    #[test]
    fn a_wrong_passphrase_never_raises_carrier() {
        let mut bench = Bench::new();
        let mut actions = Vec::new();
        bench
            .station
            .connect(
                SSID,
                b"not the passphrase",
                entropy(),
                bench.now,
                &mut actions,
            )
            .unwrap();
        bench.run(actions);
        assert_ne!(bench.station.status(), Status::Connected);
        assert!(bench.carrier.is_empty());
        assert!(!bench.session.carrier());
    }

    #[test]
    fn a_protected_arp_round_trip_hides_the_target_address_on_the_air() {
        let mut bench = Bench::new();
        bench.connect();
        let sent_before = bench.session.air().sent.len();
        bench.session.ethernet(&arp_request(GATEWAY));
        let mut sink = take(&mut bench.sink);
        bench.session.pump(&mut sink);
        let reply = sink
            .0
            .iter()
            .find_map(|upcall| match upcall {
                Upcall::Ethernet(frame) => Some(frame.clone()),
                _ => None,
            })
            .expect("the gateway answered");
        assert_eq!(reply[12..14], [0x08, 0x06]);
        assert_eq!(reply[20..22], [0, 2]);
        assert_eq!(reply[28..32], GATEWAY);
        assert_eq!(reply[0..6], STATION);
        let data = &bench.session.air().sent[sent_before];
        assert_ne!(Header::parse(data).unwrap().0.flags & FLAG_PROTECTED, 0);
        assert!(
            !data.windows(4).any(|window| window == GATEWAY),
            "the target address is visible on the air"
        );
    }
}
