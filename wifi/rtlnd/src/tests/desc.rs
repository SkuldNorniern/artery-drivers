use super::rig::{RX_CRC_ERROR, RX_PHY_STATUS, rx_packet};
use crate::rxdesc::{BYTES as RX_BYTES, packets};
use crate::txdesc::{self, BYTES, Descriptor, checksum};

fn descriptor() -> Descriptor {
    Descriptor {
        length: 0x123,
        broadcast: true,
        queue: txdesc::QUEUE_MANAGEMENT,
        rate: 0x08,
        sequence: 0xABC,
    }
}

fn encoded(descriptor: &Descriptor) -> [u8; BYTES] {
    let mut out = [0u8; BYTES];
    descriptor.encode(&mut out);
    out
}

fn word(bytes: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
}

#[test]
fn a_transmit_descriptor_places_length_offset_queue_rate_and_sequence_in_their_fields() {
    let bytes = encoded(&descriptor());
    let first = word(&bytes, 0);
    assert_eq!(first & 0xFFFF, 0x123);
    assert_eq!(first >> 16 & 0xFF, 32);
    assert_ne!(first & 1 << 24, 0);
    assert_ne!(first & 1 << 26, 0);
    assert_ne!(first & 1 << 27, 0);
    assert_ne!(first & 1 << 31, 0);
    assert_eq!(word(&bytes, 1) >> 8 & 0x1F, 0x12);
    assert_eq!(word(&bytes, 3) >> 16 & 0xFFF, 0xABC);
    assert_eq!(word(&bytes, 5) & 0x3F, 0x08);
}

#[test]
fn a_unicast_frame_does_not_set_the_broadcast_bit() {
    let mut unicast = descriptor();
    unicast.broadcast = false;
    assert_eq!(word(&encoded(&unicast), 0) & 1 << 24, 0);
}

#[test]
fn the_descriptor_checksum_makes_the_xor_of_all_sixteen_halfwords_zero() {
    let bytes = encoded(&descriptor());
    let all = bytes.as_chunks::<2>().0.iter().fold(0u16, |sum, pair| {
        sum ^ u16::from_le_bytes([pair[0], pair[1]])
    });
    assert_eq!(all, 0);
    let mut blank = bytes;
    blank[28] = 0;
    blank[29] = 0;
    assert_eq!(checksum(&blank), u16::from_le_bytes([bytes[28], bytes[29]]));
}

#[test]
fn a_receive_buffer_with_one_packet_yields_its_payload_rate_and_status() {
    let buffer = rx_packet(&[1, 2, 3, 4, 5], &[], 0, 0x0B, 0);
    let all: Vec<_> = packets(&buffer).collect();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].data, &[1, 2, 3, 4, 5]);
    assert_eq!(all[0].rate, 0x0B);
    assert!(!all[0].crc_error);
}

#[test]
fn driver_info_and_shift_bytes_are_skipped_before_the_payload() {
    let buffer = rx_packet(
        &[9, 9, 9],
        &[0x28, 0, 0, 0, 0, 0, 0, 0],
        2,
        0x04,
        RX_PHY_STATUS,
    );
    let all: Vec<_> = packets(&buffer).collect();
    assert_eq!(all[0].data, &[9, 9, 9]);
}

#[test]
fn aggregated_packets_are_found_at_128_byte_boundaries() {
    let mut buffer = rx_packet(&[1; 100], &[], 0, 0x04, 0);
    buffer.extend(rx_packet(&[2; 20], &[], 0, 0x04, RX_CRC_ERROR));
    buffer.extend(rx_packet(&[3; 300], &[], 0, 0x04, 0));
    let all: Vec<_> = packets(&buffer).collect();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].data, &[1; 100][..]);
    assert_eq!(all[1].data, &[2; 20][..]);
    assert!(all[1].crc_error);
    assert_eq!(all[2].data, &[3; 300][..]);
}

#[test]
fn a_truncated_packet_or_a_zero_length_one_ends_the_walk() {
    let buffer = rx_packet(&[1; 100], &[], 0, 0x04, 0);
    assert_eq!(packets(&buffer[..RX_BYTES + 50]).count(), 0);
    assert_eq!(packets(&buffer[..10]).count(), 0);
    let mut zero = buffer.clone();
    zero[0] = 0;
    zero[1] = 0;
    assert_eq!(packets(&zero).count(), 0);
    let mut two = buffer.clone();
    two.extend(vec![0u8; 128]);
    assert_eq!(packets(&two).count(), 1);
}

#[test]
fn signal_strength_comes_from_the_driver_info_by_modulation_and_is_floored_without_it() {
    let ofdm = rx_packet(
        &[1; 10],
        &[0x28, 0, 0, 0, 0, 0, 0, 0],
        0,
        0x04,
        RX_PHY_STATUS,
    );
    assert_eq!(packets(&ofdm).next().unwrap().rssi, -30);
    let cck = rx_packet(
        &[1; 10],
        &[0xA7, 0, 0, 0, 0, 0, 0, 0],
        0,
        0x01,
        RX_PHY_STATUS,
    );
    assert_eq!(packets(&cck).next().unwrap().rssi, -36);
    let none = rx_packet(&[1; 10], &[], 0, 0x04, 0);
    assert_eq!(packets(&none).next().unwrap().rssi, -110);
    let loud = rx_packet(
        &[1; 10],
        &[0x3F, 0, 0, 0, 0, 0, 0, 0],
        0,
        0x0C,
        RX_PHY_STATUS,
    );
    assert_eq!(packets(&loud).next().unwrap().rssi, 0);
}
