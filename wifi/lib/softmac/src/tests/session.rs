use super::rig::{Inbound, Rig, Wire};
use crate::air::Air;
use crate::session::Sink;
use ieee80211::data::{Direction, ETHERTYPE_EAPOL, from_ethernet, to_ethernet};
use ieee80211::header::{Header, SUBTYPE_BEACON, SUBTYPE_DEAUTHENTICATION, SUBTYPE_PROBE_REQUEST};
use std::collections::VecDeque;
use wifiport::message::{Bind, FrameKind, InstallKey, KeyKind, MAX_BYTES, Message, Refusal, Scan};
use wland::bip;
use wland::ccmp::Ccmp;

const STATION: [u8; 6] = [2, 0, 0, 0, 0, 2];
const BSSID: [u8; 6] = [2, 0, 0, 0, 0, 1];
const TK: [u8; 16] = [0x5a; 16];
const GTK: [u8; 16] = [0xa5; 16];
const IGTK: [u8; 16] = [0x6c; 16];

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

fn connected(session: &mut Rig<Script>, sink: &mut Capture) {
    session.command(
        sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
    session.command(sink, &key(KeyKind::Pairwise, 0, TK), 0);
    session.command(sink, &key(KeyKind::Group, 1, GTK), 0);
    session.command(sink, &Message::Authorize(true), 0);
    sink.0.clear();
}

fn ethernet(destination: [u8; 6], source: [u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = destination.to_vec();
    out.extend(source);
    out.extend(ethertype.to_be_bytes());
    out.extend(payload);
    out
}

fn from_access_point(ethernet: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; 400];
    let length = from_ethernet(&mut frame, Direction::FromAccessPoint, BSSID, ethernet, 3).unwrap();
    frame.truncate(length);
    frame
}

fn seal(cipher: &mut Ccmp, frame: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; frame.len() + 16];
    let length = cipher.encrypt(frame, &mut out).unwrap();
    out.truncate(length);
    out
}

fn management(subtype: u8, receiver: [u8; 6]) -> Vec<u8> {
    let mut frame = vec![0u8; 40];
    Header::management(subtype, receiver, BSSID, BSSID)
        .write(&mut frame)
        .unwrap();
    frame
}

#[test]
fn a_scan_tunes_each_channel_for_its_dwell_sends_a_probe_and_then_reports_done() {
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
fn a_scan_that_tunes_nothing_is_refused_and_still_ends() {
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
fn a_second_scan_or_a_channel_change_during_a_sweep_is_refused() {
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
fn management_frames_for_this_station_or_everyone_go_up_whole_and_the_rest_do_not() {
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
fn keys_are_refused_until_a_bind_and_a_group_slot_beyond_key_id_three_is_refused() {
    let mut session = session();
    let mut sink = Capture::default();
    session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
    assert_eq!(sink.0, [stack(Message::Failed(Refusal::NotBound))]);
    sink.0.clear();
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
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
fn carrier_follows_authorization_and_drops_with_the_keys_or_the_binding() {
    let mut session = session();
    let mut sink = Capture::default();
    session.command(&mut sink, &Message::Authorize(true), 0);
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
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
fn eapol_leaves_in_the_clear_until_a_pairwise_key_exists_and_protected_after() {
    let mut session = session();
    let mut sink = Capture::default();
    session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
    assert_eq!(sink.0, [stack(Message::Failed(Refusal::NotBound))]);
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
    session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
    let clear = session.air().sent.remove(0);
    assert_eq!(Header::parse(&clear).unwrap().0.flags & 0x40, 0);
    session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
    session.frame(&mut sink, FrameKind::Eapol, &[1, 2, 3]);
    let sealed = session.air().sent.remove(0);
    assert_ne!(Header::parse(&sealed).unwrap().0.flags & 0x40, 0);
    let mut plain = vec![0u8; sealed.len()];
    let length = Ccmp::new(TK).decrypt(&sealed, &mut plain).unwrap();
    assert_eq!(plain[..22], clear[..22]);
    assert_eq!(plain[24..length], clear[24..]);
}

#[test]
fn unprotected_eapol_goes_up_as_its_payload_even_before_bind_and_other_unprotected_data_does_not() {
    let mut session = session();
    let mut sink = Capture::default();
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
    let eapol = from_access_point(&ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[9, 8, 7, 6]));
    let ip = from_access_point(&ethernet(STATION, BSSID, 0x0800, &[9, 8, 7, 6]));
    session.air().inbound.push_back((ip, false));
    session.air().inbound.push_back((eapol, false));
    session.pump(&mut sink);
    assert_eq!(sink.0, [Event::Frame(FrameKind::Eapol, vec![9, 8, 7, 6])]);
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
    let mut stranger = from_access_point(&ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[1]));
    stranger[10..16].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
    session.air().inbound.push_back((stranger, false));
    session.pump(&mut sink);
    assert_eq!(sink.0.len(), 1);
}

#[test]
fn data_leaves_sealed_under_the_pairwise_key_with_an_advancing_packet_number() {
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
        let length = to_ethernet(&plain[..length], Direction::ToAccessPoint, &mut back).unwrap();
        assert_eq!(&back[..length], &payload[..]);
    }
}

#[test]
fn protected_downlink_data_reaches_the_stack_once_and_a_replay_or_wrong_key_does_not() {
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
fn protected_data_is_dropped_before_authorization() {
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
fn protected_eapol_reaches_the_stack_even_before_authorization() {
    let mut session = session();
    let mut sink = Capture::default();
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
    session.command(&mut sink, &key(KeyKind::Pairwise, 0, TK), 0);
    let body = ethernet(STATION, BSSID, ETHERTYPE_EAPOL, &[3, 3, 3]);
    let frame = seal(&mut Ccmp::new(TK), &from_access_point(&body));
    session.air().inbound.push_back((frame, false));
    session.pump(&mut sink);
    assert_eq!(sink.0, [Event::Frame(FrameKind::Eapol, vec![3, 3, 3])]);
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
fn group_addressed_data_opens_under_the_group_key_selected_by_key_id_with_its_own_replay_window() {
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
fn a_group_rekey_replaces_the_key_and_resets_its_replay_window() {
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
fn broadcast_deauthentication_needs_a_valid_integrity_tag_and_a_newer_packet_number() {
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
fn an_unprotected_deauthentication_is_dropped_once_the_integrity_key_is_installed() {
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
fn unicast_protected_management_goes_out_sealed_and_comes_back_opened() {
    let mut session = session();
    let mut sink = Capture::default();
    connected(&mut session, &mut sink);
    let action = management(13, BSSID);
    session.frame(&mut sink, FrameKind::ProtectedManagement, &action);
    let sealed = session.air().sent.remove(0);
    let mut plain = vec![0u8; sealed.len()];
    let length = Ccmp::new(TK).decrypt(&sealed, &mut plain).unwrap();
    assert_eq!(&plain[..length], &action[..]);
    let mut from_ap = management(13, STATION);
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
fn a_frame_the_radio_refuses_to_send_is_reported_to_the_stack_for_every_kind() {
    let mut session = session();
    let mut sink = Capture::default();
    session.air().unsent = true;
    session.frame(
        &mut sink,
        FrameKind::Management,
        &management(SUBTYPE_BEACON, BSSID),
    );
    session.command(
        &mut sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: false,
        }),
        0,
    );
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

fn open_link(session: &mut Rig<Script>, sink: &mut Capture) {
    session.command(
        sink,
        &Message::Bind(Bind {
            bssid: BSSID,
            aid: 1,
            open: true,
        }),
        0,
    );
    session.command(sink, &Message::Authorize(true), 0);
}

#[test]
fn an_open_link_gets_carrier_with_no_key_and_carries_data_unprotected() {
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
    assert_eq!(sent[1] & 0x40, 0);
}

#[test]
fn a_protected_link_still_refuses_unprotected_data_and_carrier_without_keys() {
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
