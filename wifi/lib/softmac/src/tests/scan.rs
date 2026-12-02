use crate::air::Air;
use crate::cipher::Cipher;
use crate::link::{Channel, Plan};
use crate::session::{Received, ScanReport, Session, Sink};
use ieee80211::Address;
use ieee80211::management::{Advertisement, CAPABILITY_ESS, write_beacon};
use std::collections::VecDeque;
use wifiport::message::{FrameKind, Message};
use wland::station::{Action, Station};

const STATION: Address = [2, 0, 0, 0, 0, 2];
const RATES: [u8; 8] = [0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24];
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
fn a_scan_reports_every_network_heard_on_its_channel_to_the_station_and_ends_with_a_report() {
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
