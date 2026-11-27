use super::device::{chip, open};
use super::rig::rx_packet;
use crate::device::receive;
use ieee80211::header::{Header, SUBTYPE_PROBE_REQUEST, TYPE_MANAGEMENT};
use softmac::cipher::Cipher;
use softmac::link::BAND_2GHZ;
use softmac::session::{Session, Sink};
use wifiport::message::{FrameKind, MAX_BYTES, Message, Scan};
use wifisim::access_point::{AccessPoint, Secrets};
use wland::supplicant::Akm;

#[derive(Default)]
struct Capture {
    frames: Vec<(FrameKind, u8, i8, Vec<u8>)>,
    messages: Vec<Vec<u8>>,
}

impl Sink for Capture {
    fn stack(&mut self, message: &Message<'_>) {
        let mut bytes = [0u8; MAX_BYTES];
        let length = message.encode(&mut bytes);
        self.messages.push(bytes[..length].to_vec());
    }

    fn frame(&mut self, kind: FrameKind, channel: u8, rssi: i8, data: &[u8]) {
        self.frames.push((kind, channel, rssi, data.to_vec()));
    }

    fn ethernet(&mut self, _frame: &[u8]) {}

    fn carrier(&mut self, _up: bool) {}
}

#[test]
fn a_scan_through_the_device_probes_on_the_management_endpoint_and_lists_a_beacon_it_receives() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    let mut session = Session::new(device.address, BAND_2GHZ, Cipher::Software);
    let mut sink = Capture::default();
    session.command(
        &mut device,
        &mut sink,
        &Message::Scan(Scan {
            channel: 6,
            dwell_ms: 40,
        }),
        0,
    );
    assert_eq!(device.channel(), 6);
    let (endpoint, unit) = device.queue.start().unwrap();
    assert_eq!(endpoint, 0x02);
    let (header, _) = Header::parse(&unit[32..]).unwrap();
    assert_eq!(
        (header.kind, header.subtype),
        (TYPE_MANAGEMENT, SUBTYPE_PROBE_REQUEST)
    );
    device.queue.finish();

    let mut point = AccessPoint::new(
        [2, 0, 0, 0, 0, 1],
        b"simnet",
        6,
        b"correct horse",
        Akm::Psk,
        -42,
        Secrets {
            anonce: [1; 32],
            gtk: [2; 16],
            sae: [3; 96],
        },
    );
    let beacon = point.beacon();
    let buffer = rx_packet(&beacon, &[0x28, 0, 0, 0, 0, 0, 0, 0], 0, 0x04, 1 << 26);
    let received: Vec<_> = receive(device.channel(), &buffer).collect();
    for packet in &received {
        session.receive(&mut sink, packet);
    }
    assert_eq!(sink.frames.len(), 1);
    let (kind, channel, rssi, data) = &sink.frames[0];
    assert_eq!((*kind, *channel, *rssi), (FrameKind::Management, 6, -30));
    assert_eq!(data, &beacon);

    session.tick(&mut device, &mut sink, 40);
    assert_eq!(sink.messages.last().unwrap(), &[3]);
}
