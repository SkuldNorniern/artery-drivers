use super::rig::rx_packet;
use crate::rxdesc::packets;
use crate::txdesc::{self, BYTES, Descriptor, checksum};

fn descriptor() -> Descriptor {
    Descriptor {
        length: 0x123,
        broadcast: true,
        queue: txdesc::QUEUE_MANAGEMENT,
        rate: 0x6B,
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
fn a_transmit_descriptor_is_48_bytes_with_length_offset_queue_rate_and_sequence_in_place() {
    let bytes = encoded(&descriptor());
    assert_eq!(word(&bytes, 0) & 0xFFFF, 0x123);
    assert_eq!(word(&bytes, 0) >> 16 & 0xFF, 48);
    assert_ne!(word(&bytes, 0) & 1 << 24, 0);
    assert_ne!(word(&bytes, 0) & 1 << 26, 0);
    assert_eq!(word(&bytes, 1) >> 8 & 0x1F, 0x12);
    assert_ne!(word(&bytes, 3) & 1 << 8, 0);
    assert_eq!(word(&bytes, 4) & 0x7F, 0x6B);
    assert_eq!(word(&bytes, 9) >> 12 & 0xFFF, 0xABC);
}

#[test]
fn the_checksum_covers_the_first_32_bytes_and_makes_their_halfword_xor_zero() {
    let bytes = encoded(&descriptor());
    let all = bytes[..32]
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0u16, |sum, pair| sum ^ u16::from_le_bytes(*pair));
    assert_eq!(all, 0);
    let mut tail = bytes;
    tail[40] ^= 0xFF;
    assert_eq!(checksum(&tail), checksum(&bytes));
}

#[test]
fn a_receive_buffer_walks_aggregated_packets_and_keeps_all_seven_rate_bits() {
    let mut buffer = rx_packet(&[1; 100], &[], 0x7F, 0);
    buffer.extend(rx_packet(&[2; 20], &[], 0x0C, 1 << 14));
    let all: Vec<_> = packets(&buffer).collect();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].rate, 0x7F);
    assert_eq!(all[1].data, &[2; 20][..]);
    assert!(all[1].crc_error);
}

#[test]
fn signal_strength_is_the_reported_power_index_less_110_and_floored_without_driver_info() {
    let info = [0u8, 60, 0, 0, 0, 0, 0, 0];
    let with = rx_packet(&[1; 10], &info, 0x04, 1 << 26);
    assert_eq!(packets(&with).next().unwrap().rssi, -50);
    let loud = rx_packet(&[1; 10], &[0, 200, 0, 0, 0, 0, 0, 0], 0x04, 1 << 26);
    assert_eq!(packets(&loud).next().unwrap().rssi, 0);
    let none = rx_packet(&[1; 10], &[], 0x04, 0);
    assert_eq!(packets(&none).next().unwrap().rssi, -110);
}

#[test]
fn a_truncated_or_empty_packet_ends_the_walk() {
    let buffer = rx_packet(&[1; 100], &[], 0x04, 0);
    assert_eq!(packets(&buffer[..40]).count(), 0);
    let mut zero = buffer.clone();
    zero[0] = 0;
    zero[1] = 0;
    assert_eq!(packets(&zero).count(), 0);
}
