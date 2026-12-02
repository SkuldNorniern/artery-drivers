use crate::air::Air;
use crate::cipher::Cipher;
use crate::link::BAND_2GHZ;
use crate::session::{Received, Session, Sink};
use ieee80211::Address;
use ieee80211::data::{Direction, ETHERNET_HEADER, from_ethernet};
use ieee80211::header::FLAG_PROTECTED;
use wifiport::message::{Bind, FrameKind, InstallKey, KeyKind, Message, Refusal};

const STATION: Address = [0x02, 0, 0, 0, 0, 0x02];
const BSSID: Address = [0x02, 0, 0, 0, 0, 0x01];
const PAYLOAD: [u8; 4] = [1, 2, 3, 4];

#[derive(Default)]
struct Slots {
    installed: Vec<(KeyKind, u8)>,
    refuse: bool,
    cleared: u32,
    bound: u32,
    unbound: u32,
    sent: Vec<Vec<u8>>,
}

impl Air for Slots {
    fn tune(&mut self, _: u8) -> bool {
        true
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        self.sent.push(frame.to_vec());
        true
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
}

impl Sink for Upcalls {
    fn stack(&mut self, message: &Message<'_>) {
        if let Message::Failed(refusal) = message {
            self.refusals.push(*refusal);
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

fn key(kind: KeyKind, index: u8) -> Message<'static> {
    Message::InstallKey(InstallKey {
        kind,
        index,
        address: BSSID,
        key: [7; 16],
    })
}

fn joined() -> (Session, Slots, Upcalls) {
    let mut session = Session::new(STATION, BAND_2GHZ, Cipher::Hardware);
    let mut air = Slots::default();
    let mut sink = Upcalls::default();
    for message in [
        Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        key(KeyKind::Pairwise, 0),
        key(KeyKind::Group, 1),
        key(KeyKind::Integrity, 4),
        Message::Authorize(true),
    ] {
        session.command(&mut air, &mut sink, &message, 0);
    }
    (session, air, sink)
}

fn ethernet(source_to_station: bool) -> Vec<u8> {
    let (destination, source) = if source_to_station {
        (STATION, [0x02, 0, 0, 0, 0, 0x09])
    } else {
        (BSSID, STATION)
    };
    let mut frame = Vec::new();
    frame.extend_from_slice(&destination);
    frame.extend_from_slice(&source);
    frame.extend_from_slice(&0x0800u16.to_be_bytes());
    frame.extend_from_slice(&PAYLOAD);
    frame
}

#[test]
fn pairwise_and_group_keys_reach_the_radio_and_the_integrity_key_stays_in_software() {
    let (session, air, sink) = joined();
    assert_eq!(
        air.installed,
        vec![(KeyKind::Pairwise, 0), (KeyKind::Group, 1)]
    );
    assert_eq!(air.bound, 1);
    assert!(session.carrier());
    assert!(sink.refusals.is_empty());
}

#[test]
fn a_radio_without_a_free_key_slot_refuses_the_key_and_no_carrier_follows() {
    let mut session = Session::new(STATION, BAND_2GHZ, Cipher::Hardware);
    let mut air = Slots {
        refuse: true,
        ..Slots::default()
    };
    let mut sink = Upcalls::default();
    let bind = Message::Bind(Bind {
        bssid: BSSID,
        aid: 1,
        open: false,
    });
    for message in [bind, key(KeyKind::Pairwise, 0), Message::Authorize(true)] {
        session.command(&mut air, &mut sink, &message, 0);
    }
    assert_eq!(sink.refusals, vec![Refusal::NoKeySlot]);
    assert!(!session.carrier());
}

#[test]
fn a_protected_transmit_carries_a_counting_ccmp_header_and_leaves_the_mic_to_the_radio() {
    let (mut session, mut air, _) = joined();
    let plain = ethernet(false);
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
fn a_frame_the_radio_decrypted_is_delivered_and_one_it_could_not_is_dropped() {
    let (mut session, _, mut sink) = joined();
    let mut buffer = [0u8; 128];
    let length = from_ethernet(
        &mut buffer,
        Direction::FromAccessPoint,
        BSSID,
        &ethernet(true),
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
fn removing_keys_and_unbinding_reach_the_radio() {
    let (mut session, mut air, mut sink) = joined();
    session.command(&mut air, &mut sink, &Message::RemoveKeys, 0);
    assert_eq!(air.cleared, 1);
    assert!(!session.carrier());
    session.command(&mut air, &mut sink, &Message::Unbind, 0);
    assert_eq!((air.cleared, air.unbound), (2, 1));
}
