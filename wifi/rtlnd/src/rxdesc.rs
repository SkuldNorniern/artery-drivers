use rtlusb::rate::is_cck;

pub const BYTES: usize = 24;
pub const ALIGNMENT: usize = 128;
const LENGTH_MASK: u32 = 0x3FFF;
const CRC_ERROR: u32 = 1 << 14;
const DRIVER_INFO_SHIFT: u32 = 16;
const DRIVER_INFO_MASK: u32 = 0xF;
const DRIVER_INFO_UNIT: usize = 8;
const SHIFT_SHIFT: u32 = 24;
const SHIFT_MASK: u32 = 0x3;
const PHY_STATUS: u32 = 1 << 26;
const RATE_MASK: u32 = 0x3F;
const FLOOR: i32 = -110;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    pub crc_error: bool,
    pub rate: u8,
    pub rssi: i8,
}

fn word(bytes: &[u8], index: usize) -> u32 {
    u32::from_le_bytes([
        bytes[index * 4],
        bytes[index * 4 + 1],
        bytes[index * 4 + 2],
        bytes[index * 4 + 3],
    ])
}

fn cck_power(report: u8) -> i32 {
    let vga = i32::from(report & 0x1F);
    let power = match report >> 5 {
        7 if vga <= 27 => -100 + 2 * (27 - vga),
        7 => -100,
        6 => -48 + 2 * (2 - vga),
        5 => -42 + 2 * (7 - vga),
        4 => -36 + 2 * (7 - vga),
        3 => -24 + 2 * (7 - vga),
        2 => -6 + 2 * (5 - vga),
        1 => 8 - 2 * vga,
        _ => 14 - 2 * vga,
    };
    power + 6
}

fn signal(report: u8, rate: u8) -> i8 {
    let power = if is_cck(rate) {
        cck_power(report)
    } else {
        i32::from(report & 0x3F) * 2 + FLOOR
    };
    power.clamp(FLOOR, 0) as i8
}

fn packet(buffer: &[u8]) -> Option<(Packet<'_>, usize)> {
    let head = buffer.get(..BYTES)?;
    let first = word(head, 0);
    let length = (first & LENGTH_MASK) as usize;
    let info = ((first >> DRIVER_INFO_SHIFT) & DRIVER_INFO_MASK) as usize * DRIVER_INFO_UNIT;
    let shift = ((first >> SHIFT_SHIFT) & SHIFT_MASK) as usize;
    let start = BYTES + info + shift;
    let end = start + length;
    if length == 0 {
        return None;
    }
    let data = buffer.get(start..end)?;
    let rate = (word(head, 3) & RATE_MASK) as u8;
    let rssi = match buffer.get(BYTES) {
        Some(report) if first & PHY_STATUS != 0 && info > 0 => signal(*report, rate),
        _ => FLOOR as i8,
    };
    let consumed = end.next_multiple_of(ALIGNMENT).min(buffer.len());
    Some((
        Packet {
            data,
            crc_error: first & CRC_ERROR != 0,
            rate,
            rssi,
        },
        consumed,
    ))
}

pub struct Packets<'a> {
    rest: &'a [u8],
}

pub const fn packets(buffer: &[u8]) -> Packets<'_> {
    Packets { rest: buffer }
}

impl<'a> Iterator for Packets<'a> {
    type Item = Packet<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (packet, consumed) = packet(self.rest)?;
        self.rest = &self.rest[consumed..];
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{RX_PHY_STATUS, rx_packet};

    #[test]
    fn rx_walk_yields_the_payload_of_a_single_packet() {
        let buffer = rx_packet(&[1, 2, 3, 4, 5], &[], 0, 0x04, 0);
        let all: Vec<_> = packets(&buffer).collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].data, &[1, 2, 3, 4, 5]);
    }

    #[test]
    fn rx_walk_finds_each_packet_after_the_128_byte_padding_of_the_previous_one() {
        let mut buffer = rx_packet(&[1; 100], &[], 0, 0x04, 0);
        buffer.extend(rx_packet(&[2; 20], &[], 0, 0x04, 0));
        buffer.extend(rx_packet(&[3; 300], &[], 0, 0x04, 0));
        let all: Vec<_> = packets(&buffer).collect();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].data, &[1; 100][..]);
        assert_eq!(all[1].data, &[2; 20][..]);
        assert_eq!(all[2].data, &[3; 300][..]);
    }

    #[test]
    fn rx_walk_ends_at_a_truncated_or_zero_length_packet() {
        let buffer = rx_packet(&[1; 100], &[], 0, 0x04, 0);
        assert_eq!(packets(&buffer[..BYTES + 50]).count(), 0);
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
    fn rssi_floors_at_minus_110_without_a_phy_report_and_clamps_at_zero() {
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
}
