use super::device::{chip, open};
use super::rig::{standard_image, tables};
use softmac::cipher::Cipher;
use softmac::session::{Session, Sink};
use wifiport::message::{FrameKind, MAX_BYTES, Message, Scan};

#[derive(Default)]
struct Capture {
    messages: Vec<Vec<u8>>,
}

impl Sink for Capture {
    fn stack(&mut self, message: &Message<'_>) {
        let mut bytes = [0u8; MAX_BYTES];
        let length = message.encode(&mut bytes);
        self.messages.push(bytes[..length].to_vec());
    }

    fn frame(&mut self, _kind: FrameKind, _channel: u8, _rssi: i8, _data: &[u8]) {}

    fn ethernet(&mut self, _frame: &[u8]) {}

    fn carrier(&mut self, _up: bool) {}
}

#[test]
fn a_full_scan_probes_only_where_transmitting_is_allowed_and_ends_with_scan_done() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    let mut session = Session::new(device.address, device.plan, Cipher::Software);
    let mut sink = Capture::default();
    session.command(
        &mut device,
        &mut sink,
        &Message::Scan(Scan {
            channel: 0,
            dwell_ms: 10,
        }),
        0,
    );
    let mut probes = Vec::new();
    let mut now = 0;
    while session.deadline().is_some() {
        while let Some((_, unit)) = device.queue.start() {
            let rate = u32::from_le_bytes(unit[16..20].try_into().unwrap()) & 0x7F;
            probes.push((device.channel(), rate));
            device.queue.finish();
        }
        now += 10;
        session.tick(&mut device, &mut sink, now);
    }
    while let Some((_, unit)) = device.queue.start() {
        let rate = u32::from_le_bytes(unit[16..20].try_into().unwrap()) & 0x7F;
        probes.push((device.channel(), rate));
        device.queue.finish();
    }
    assert_eq!(probes.len(), 22);
    assert!(
        probes[..13]
            .iter()
            .all(|(channel, rate)| *channel <= 13 && *rate == 0)
    );
    assert!(
        probes[13..]
            .iter()
            .all(|(channel, rate)| *channel > 35 && *rate == 4)
    );
    assert!(
        !probes
            .iter()
            .any(|(channel, _)| (52..=144).contains(channel))
    );
    assert_eq!(sink.messages.last().unwrap(), &[3]);
}
