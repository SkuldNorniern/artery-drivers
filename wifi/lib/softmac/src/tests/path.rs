use super::rig::{Inbound, Rig, Wire};
use crate::air::Air;
use crate::session::Sink;
use ieee80211::header::{FLAG_PROTECTED, Header, SUBTYPE_PROBE_REQUEST, TYPE_MANAGEMENT};
use ieee80211::{Address, BROADCAST};
use std::collections::VecDeque;
use std::mem::take;
use wifiport::message::{FrameKind, MAX_BYTES, Message};
use wifisim::access_point::{AccessPoint, Secrets};
use wland::station::SCAN_DWELL_MS;
use wland::station::{Action, Entropy, Security, Station, Status};
use wland::supplicant::Akm;

const STATION: Address = [0x02, 0, 0, 0, 0, 0x02];
const BSSID: Address = [0x02, 0, 0, 0, 0, 0x01];
const BSSID_SAE: Address = [0x02, 0, 0, 0, 0, 0x03];
const SSID: &[u8] = b"simnet";
const PASSPHRASE: &[u8] = b"correct horse";
const GATEWAY: [u8; 4] = [10, 0, 2, 2];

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
            Action::Scan(scan) => self
                .session
                .command(&mut self.sink, &Message::Scan(scan), now),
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
            Action::Eapol(frame) => self.session.frame(&mut self.sink, FrameKind::Eapol, &frame),
            Action::Bind(bind) => self
                .session
                .command(&mut self.sink, &Message::Bind(bind), now),
            Action::InstallKey(key) => {
                self.session
                    .command(&mut self.sink, &Message::InstallKey(key), now);
            }
            Action::Authorize(open) => {
                self.session
                    .command(&mut self.sink, &Message::Authorize(open), now);
            }
            Action::RemoveKeys => self
                .session
                .command(&mut self.sink, &Message::RemoveKeys, now),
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
fn a_scan_through_the_air_trait_hands_beacons_to_wland_which_lists_each_network_on_its_channel() {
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
fn wpa2_psk_four_way_installs_keys_and_authorizes_through_the_session() {
    let mut bench = Bench::new();
    bench.connect();
    assert_eq!(bench.station.status(), Status::Connected);
    assert_eq!(bench.carrier, [true]);
    assert!(bench.refusals.is_empty());
    assert!(bench.session.carrier());
    assert!(bench.session.air().access_points[0].associated());
}

#[test]
fn a_wrong_passphrase_installs_no_key_and_raises_no_carrier() {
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
fn encrypted_data_round_trips_and_is_protected_on_the_air_in_both_directions() {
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

#[test]
fn replayed_downlink_frames_are_dropped_after_the_round_trip() {
    let mut bench = Bench::new();
    bench.connect();
    bench.session.ethernet(&arp_request(GATEWAY));
    let mut sink = Collector::default();
    bench.session.pump(&mut sink);
    assert_eq!(sink.0.len(), 1);
    let sealed = bench.session.air().sent.last().unwrap().clone();
    let mut replies = Vec::new();
    bench.session.air().access_points[0].receive(&sealed, &mut replies);
    assert!(
        replies.is_empty(),
        "the access point accepted a replayed uplink frame"
    );
}
