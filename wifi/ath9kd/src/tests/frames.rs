use crate::error::Error;
use crate::htc;
use crate::rx::{self, STATUS_BYTES};
use crate::stream::{Deframer, RX_TAG, frame};
use crate::tx::{self, Endpoints, Key, Station};
use std::vec;
use std::vec::Vec;

fn stream_of(packets: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for packet in packets {
        out.extend_from_slice(&(packet.len() as u16).to_le_bytes());
        out.extend_from_slice(&RX_TAG.to_le_bytes());
        out.extend_from_slice(packet);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn collect(deframer: &mut Deframer, chunk: &[u8]) -> (Vec<Vec<u8>>, Result<(), Error>) {
    let mut seen = Vec::new();
    let result = deframer.push(chunk, |packet| seen.push(packet.to_vec()));
    (seen, result)
}

#[test]
fn tx_stream_header_is_length_then_the_transmit_tag_little_endian() {
    let mut out = [0u8; 16];
    let total = frame(&[1, 2, 3], &mut out).expect("frame");
    assert_eq!(out[..total], [3, 0, 0x7E, 0x69, 1, 2, 3]);
}

#[test]
fn oversize_tx_packet_is_refused() {
    let mut out = [0u8; 4];
    assert_eq!(frame(&[0; 8], &mut out), Err(Error::TooLong));
}

#[test]
fn packets_in_one_transfer_are_separated_and_padding_is_skipped() {
    let bytes = stream_of(&[&[1; 5], &[2; 8], &[3; 1]]);
    let mut deframer = Deframer::new();
    let (seen, result) = collect(&mut deframer, &bytes);
    assert_eq!(result, Ok(()));
    assert_eq!(seen, [vec![1; 5], vec![2; 8], vec![3; 1]]);
}

#[test]
fn any_split_of_the_stream_yields_the_same_packets() {
    let bytes = stream_of(&[&[7; 13], &[8; 4], &[9; 30]]);
    for cut in 0..=bytes.len() {
        let mut deframer = Deframer::new();
        let (mut seen, first) = collect(&mut deframer, &bytes[..cut]);
        let (rest, second) = collect(&mut deframer, &bytes[cut..]);
        seen.extend(rest);
        assert_eq!((first, second), (Ok(()), Ok(())));
        assert_eq!(seen, [vec![7; 13], vec![8; 4], vec![9; 30]], "cut {cut}");
    }
}

#[test]
fn byte_at_a_time_delivery_yields_the_same_packets() {
    let bytes = stream_of(&[&[5; 3], &[6; 6]]);
    let mut deframer = Deframer::new();
    let mut seen = Vec::new();
    for byte in &bytes {
        deframer
            .push(&[*byte], |packet| seen.push(packet.to_vec()))
            .expect("push");
    }
    assert_eq!(seen, [vec![5; 3], vec![6; 6]]);
}

#[test]
fn wrong_tag_drops_the_rest_of_the_transfer_and_resynchronises_on_the_next() {
    let mut bytes = stream_of(&[&[1; 4]]);
    bytes[2] ^= 0xFF;
    bytes.extend_from_slice(&stream_of(&[&[2; 4]]));
    let mut deframer = Deframer::new();
    let (seen, result) = collect(&mut deframer, &bytes);
    assert_eq!(result, Err(Error::Malformed));
    assert!(seen.is_empty());
    let (seen, result) = collect(&mut deframer, &stream_of(&[&[3; 4]]));
    assert_eq!(result, Ok(()));
    assert_eq!(seen, [vec![3; 4]]);
}

#[test]
fn packet_larger_than_the_buffer_is_skipped_without_losing_sync() {
    let big = vec![0xAA; 5000];
    let bytes = stream_of(&[&big, &[4; 4]]);
    let mut deframer = Deframer::new();
    let (seen, result) = collect(&mut deframer, &bytes);
    assert_eq!(result, Ok(()));
    assert_eq!(seen, [vec![4; 4]]);
}

#[test]
fn zero_length_packet_is_ignored() {
    let bytes = stream_of(&[&[], &[1; 4]]);
    let mut deframer = Deframer::new();
    let (seen, _) = collect(&mut deframer, &bytes);
    assert_eq!(seen, [vec![1; 4]]);
}

fn status(errors: u8, key: u8, frame: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; STATUS_BYTES];
    out[8..10].copy_from_slice(&(frame.len() as u16).to_be_bytes());
    out[10] = errors;
    out[12] = (-60i8) as u8;
    out[19] = key;
    out.extend_from_slice(frame);
    out
}

fn management(length: usize) -> Vec<u8> {
    let mut frame = vec![0u8; length];
    frame[0] = 0x80;
    frame
}

#[test]
fn management_frame_is_returned_with_its_signal() {
    let payload = status(0, 0xFF, &management(40));
    let mut buffer = [0u8; 256];
    let (info, frame) = rx::parse(&payload, &mut buffer)
        .expect("parse")
        .expect("frame");
    assert_eq!(frame, &management(40)[..]);
    assert_eq!(info.rssi, -60);
    assert!(!info.decrypted && !info.crc_error && !info.key_error);
}

#[test]
fn datalen_that_disagrees_with_the_payload_is_malformed() {
    let mut payload = status(0, 0xFF, &management(40));
    payload[9] = 39;
    let mut buffer = [0u8; 256];
    assert_eq!(
        rx::parse(&payload, &mut buffer).map(|_| ()),
        Err(Error::Malformed)
    );
    assert_eq!(
        rx::parse(&payload[..10], &mut buffer).map(|_| ()),
        Err(Error::Malformed)
    );
}

#[test]
fn phy_errors_and_runts_are_dropped() {
    let mut buffer = [0u8; 256];
    assert_eq!(
        rx::parse(&status(0x02, 0xFF, &management(40)), &mut buffer),
        Ok(None)
    );
    assert_eq!(
        rx::parse(&status(0, 0xFF, &[0x80; 9]), &mut buffer),
        Ok(None)
    );
}

#[test]
fn crc_errors_are_reported_not_hidden() {
    let mut buffer = [0u8; 256];
    let (info, _) = rx::parse(&status(0x01, 0xFF, &management(30)), &mut buffer)
        .expect("parse")
        .expect("frame");
    assert!(info.crc_error);
}

fn qos_data(payload: &[u8], protected: bool) -> Vec<u8> {
    let mut frame = vec![0u8; 26];
    frame[0] = 0x88;
    frame[1] = 0x02 | if protected { 0x40 } else { 0 };
    frame[24] = 5;
    frame.extend_from_slice(payload);
    frame
}

#[test]
fn alignment_padding_the_hardware_inserts_after_the_header_is_removed() {
    let plain = qos_data(&[9; 20], false);
    let mut padded = plain[..26].to_vec();
    padded.extend_from_slice(&[0, 0]);
    padded.extend_from_slice(&plain[26..]);
    let mut buffer = [0u8; 256];
    let (_, frame) = rx::parse(&status(0, 0xFF, &padded), &mut buffer)
        .expect("parse")
        .expect("frame");
    assert_eq!(frame, &plain[..]);
}

#[test]
fn hardware_decrypted_ccmp_frame_loses_its_header_and_mic_and_the_protected_flag() {
    let mut body = vec![0xEE; 8];
    body.extend_from_slice(&[7; 20]);
    body.extend_from_slice(&[0xDD; 8]);
    let sealed = qos_data(&body, true);
    let mut padded = sealed[..26].to_vec();
    padded.extend_from_slice(&[0, 0]);
    padded.extend_from_slice(&sealed[26..]);
    let mut buffer = [0u8; 256];
    let (info, frame) = rx::parse(&status(0, 3, &padded), &mut buffer)
        .expect("parse")
        .expect("frame");
    assert!(info.decrypted);
    assert_eq!(frame, &qos_data(&[7; 20], false)[..]);
}

#[test]
fn decrypt_failure_leaves_the_frame_sealed_and_flags_the_key_error() {
    let sealed = qos_data(&[1; 40], true);
    let mut padded = sealed[..26].to_vec();
    padded.extend_from_slice(&[0, 0]);
    padded.extend_from_slice(&sealed[26..]);
    let mut buffer = [0u8; 256];
    let (info, frame) = rx::parse(&status(0x08, 3, &padded), &mut buffer)
        .expect("parse")
        .expect("frame");
    assert!(info.key_error && !info.decrypted);
    assert_eq!(frame.len(), sealed.len());
}

#[test]
fn rx_frames_on_other_endpoints_are_ignored_and_trailers_are_cut() {
    let payload = status(0, 0xFF, &management(40));
    let mut with_trailer = payload.clone();
    with_trailer.extend_from_slice(&[1, 2, 3, 4]);
    let mut htc_frame = vec![5, 2];
    htc_frame.extend_from_slice(&(with_trailer.len() as u16).to_be_bytes());
    htc_frame.extend_from_slice(&[4, 0, 0, 0]);
    htc_frame.extend_from_slice(&with_trailer);
    let mut buffer = [0u8; 256];
    assert!(
        rx::from_htc(&htc_frame, &mut buffer, &[0, 6])
            .expect("parse")
            .is_some()
    );
    assert_eq!(rx::from_htc(&htc_frame, &mut buffer, &[5]), Ok(None));
}

const ENDPOINTS: Endpoints = Endpoints {
    management: 4,
    data: 7,
};
const STATION: Station = Station { node: 1, vif: 0 };

#[test]
fn management_frame_gets_the_eight_byte_management_header_on_the_management_endpoint() {
    let mut out = [0u8; 256];
    let frame = management(30);
    let total = tx::build(&frame, STATION, ENDPOINTS, Key::Clear, 9, &mut out).expect("build");
    let decoded = htc::decode(&out[..total]).expect("htc");
    assert_eq!(decoded.endpoint, 4);
    assert_eq!(decoded.payload[..8], [1, 0, 0, 0, 0, 0xFF, 9, 0]);
    assert_eq!(&decoded.payload[8..], &frame[..]);
}

#[test]
fn data_frame_gets_the_twelve_byte_data_header_with_its_key_and_alignment_padding() {
    let mut out = [0u8; 256];
    let frame = qos_data(&[3; 10], true);
    let total = tx::build(&frame, STATION, ENDPOINTS, Key::Aes(2), 11, &mut out).expect("build");
    let decoded = htc::decode(&out[..total]).expect("htc");
    assert_eq!(decoded.endpoint, 7);
    assert_eq!(decoded.payload[..12], [2, 1, 0, 0, 0, 0, 0, 0, 2, 2, 11, 0]);
    assert_eq!(&decoded.payload[12..38], &frame[..26]);
    assert_eq!(decoded.payload[38..40], [0, 0]);
    assert_eq!(&decoded.payload[40..], &frame[26..]);
}

#[test]
fn oversize_frame_is_refused_before_building() {
    let mut out = [0u8; 4096];
    let frame = vec![0x80; tx::MAX_FRAME + 1];
    assert_eq!(
        tx::build(&frame, STATION, ENDPOINTS, Key::Clear, 0, &mut out),
        Err(Error::TooLong)
    );
}
