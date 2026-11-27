use crate::dma::{
    FLAG_80211, QSEL_EDCA, command_info, event_sequence, event_type, packet_info, round4, segments,
    wrap,
};

fn segment(body: &[u8], trailer: u32) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(&trailer.to_le_bytes());
    bytes
}

#[test]
fn a_command_frame_pads_its_payload_and_ends_with_four_zero_bytes() {
    let mut out = [0xaau8; 32];
    let info = command_info(8, 3, 12);
    let length = wrap(&mut out, info, &[1, 2, 3, 4, 5]).unwrap();
    assert_eq!(length, 4 + 8 + 4);
    assert_eq!(&out[..4], &info.to_le_bytes());
    assert_eq!(&out[4..12], &[1, 2, 3, 4, 5, 0, 0, 0]);
    assert_eq!(&out[12..16], &[0, 0, 0, 0]);
}

#[test]
fn a_command_info_word_carries_port_type_sequence_and_command() {
    let info = command_info(16, 0xb, 31);
    assert_eq!(info & 0xffff, 16);
    assert_eq!((info >> 16) & 0xf, 0xb);
    assert_eq!((info >> 20) & 0x7f, 31);
    assert_eq!((info >> 27) & 7, 2);
    assert_eq!(info >> 30, 1);
}

#[test]
fn a_packet_info_word_selects_the_edca_queue_and_the_wlan_port() {
    let info = packet_info(48, QSEL_EDCA, FLAG_80211);
    assert_eq!(info & 0xffff, 48);
    assert_eq!((info >> 25) & 3, QSEL_EDCA);
    assert_eq!((info >> 27) & 7, 0);
    assert_eq!(info >> 30, 0);
    assert_ne!(info & FLAG_80211, 0);
}

#[test]
fn a_wrap_into_a_buffer_that_is_too_small_is_refused() {
    let mut out = [0u8; 10];
    assert_eq!(wrap(&mut out, 0, &[0; 4]), None);
}

#[test]
fn an_event_word_exposes_its_sequence_and_type() {
    let word = (5u32 << 16) | (2 << 20);
    assert_eq!((event_sequence(word), event_type(word)), (5, 2));
    assert_eq!(round4(5), 8);
}

#[test]
fn aggregated_segments_are_split_at_their_length_words() {
    let mut transfer = segment(&[1; 12], 0xa0);
    transfer.extend(segment(&[2; 8], 0xb0));
    let found: Vec<_> = segments(&transfer, 8).collect();
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].body, found[0].trailer), (&[1u8; 12][..], 0xa0));
    assert_eq!((found[1].body, found[1].trailer), (&[2u8; 8][..], 0xb0));
}

#[test]
fn a_segment_that_overruns_the_transfer_ends_the_walk() {
    let mut transfer = segment(&[1; 12], 0);
    let mut cut = segment(&[2; 12], 0);
    cut.truncate(10);
    transfer.extend(cut);
    assert_eq!(segments(&transfer, 8).count(), 1);
}

#[test]
fn an_unaligned_or_short_segment_ends_the_walk() {
    assert_eq!(segments(&segment(&[1; 6], 0), 4).count(), 0);
    assert_eq!(segments(&segment(&[1; 4], 0), 8).count(), 0);
    assert_eq!(segments(&[0u8; 8], 4).count(), 0);
}
