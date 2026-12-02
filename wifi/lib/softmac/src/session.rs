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
