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
const RATE_MASK: u32 = 0x7F;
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

fn signal(report: u8) -> i8 {
    (i32::from(report) + FLOOR).clamp(FLOOR, 0) as i8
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
    let rssi = match buffer.get(BYTES + 1) {
        Some(report) if first & PHY_STATUS != 0 && info > 0 => signal(*report),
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
    use super::packets;
    use crate::rig::rx_packet;

    #[test]
    fn a_receive_buffer_yields_every_aggregated_packet_in_order() {
        let mut buffer = rx_packet(&[1; 100], &[], 0x7F, 0);
        buffer.extend(rx_packet(&[2; 20], &[], 0x0C, 1 << 14));
        let all: Vec<_> = packets(&buffer).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].data, &[2; 20][..]);
        assert!(all[1].crc_error);
    }

    #[test]
    fn a_truncated_or_zero_length_packet_ends_the_walk() {
        let buffer = rx_packet(&[1; 100], &[], 0x04, 0);
        assert_eq!(packets(&buffer[..40]).count(), 0);
        let mut zero = buffer.clone();
        zero[0] = 0;
        zero[1] = 0;
        assert_eq!(packets(&zero).count(), 0);
    }
}
