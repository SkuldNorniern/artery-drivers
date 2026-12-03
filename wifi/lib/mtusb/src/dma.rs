pub const HEADER_BYTES: usize = 4;
pub const TRAILER_BYTES: usize = 4;

const INFO_LENGTH_MASK: u32 = 0xffff;
const INFO_PORT_SHIFT: u32 = 27;
const INFO_TYPE_SHIFT: u32 = 30;
const PACKET_QSEL_SHIFT: u32 = 25;
const COMMAND_SEQUENCE_SHIFT: u32 = 16;
const COMMAND_TYPE_SHIFT: u32 = 20;

pub const PORT_WLAN: u32 = 0;
pub const PORT_CPU_TX: u32 = 2;
pub const TYPE_PACKET: u32 = 0;
pub const TYPE_COMMAND: u32 = 1;
pub const QSEL_EDCA: u32 = 2;
pub const FLAG_80211: u32 = 1 << 19;
pub const FLAG_WIRELESS_INFO_VALID: u32 = 1 << 24;

pub const EVENT_COMMAND_DONE: u32 = 0;

pub const fn round4(length: usize) -> usize {
    (length + 3) & !3
}

pub const fn packet_info(length: usize, qsel: u32, flags: u32) -> u32 {
    flags
        | (qsel << PACKET_QSEL_SHIFT)
        | (length as u32 & INFO_LENGTH_MASK)
        | (PORT_WLAN << INFO_PORT_SHIFT)
        | (TYPE_PACKET << INFO_TYPE_SHIFT)
}

pub const fn command_info(length: usize, sequence: u8, command: u8) -> u32 {
    ((command as u32) << COMMAND_TYPE_SHIFT)
        | (((sequence & 0xf) as u32) << COMMAND_SEQUENCE_SHIFT)
        | (length as u32 & INFO_LENGTH_MASK)
        | (PORT_CPU_TX << INFO_PORT_SHIFT)
        | (TYPE_COMMAND << INFO_TYPE_SHIFT)
}

pub const fn event_sequence(word: u32) -> u8 {
    ((word >> COMMAND_SEQUENCE_SHIFT) & 0xf) as u8
}

pub const fn event_type(word: u32) -> u32 {
    (word >> COMMAND_TYPE_SHIFT) & 0xf
}

pub fn wrap(out: &mut [u8], info: u32, payload: &[u8]) -> Option<usize> {
    let padded = round4(payload.len());
    let total = HEADER_BYTES + padded + TRAILER_BYTES;
    let target = out.get_mut(..total)?;
    target[..HEADER_BYTES].copy_from_slice(&info.to_le_bytes());
    target[HEADER_BYTES..HEADER_BYTES + payload.len()].copy_from_slice(payload);
    target[HEADER_BYTES + payload.len()..].fill(0);
    Some(total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    pub body: &'a [u8],
    pub trailer: u32,
}

pub struct Segments<'a> {
    rest: &'a [u8],
    minimum: usize,
}

pub fn segments(transfer: &[u8], minimum: usize) -> Segments<'_> {
    Segments {
        rest: transfer,
        minimum,
    }
}

impl<'a> Iterator for Segments<'a> {
    type Item = Segment<'a>;

    fn next(&mut self) -> Option<Segment<'a>> {
        let head = self.rest.get(..HEADER_BYTES)?;
        let length = usize::from(u16::from_le_bytes([head[0], head[1]]));
        let total = HEADER_BYTES + length + TRAILER_BYTES;
        if length == 0 || length % 4 != 0 || length < self.minimum || total > self.rest.len() {
            self.rest = &[];
            return None;
        }
        let segment = &self.rest[..total];
        self.rest = &self.rest[total..];
        let tail = &segment[total - TRAILER_BYTES..];
        Some(Segment {
            body: &segment[HEADER_BYTES..total - TRAILER_BYTES],
            trailer: u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{segments, wrap};

    fn segment(body: &[u8], trailer: u32) -> Vec<u8> {
        let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(&trailer.to_le_bytes());
        bytes
    }

    #[test]
    fn a_frame_pads_its_payload_to_four_bytes_and_zero_fills_the_trailer() {
        let mut out = [0xaau8; 32];
        let length = wrap(&mut out, 0x1234_5678, &[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(length, 4 + 8 + 4);
        assert_eq!(&out[..4], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&out[4..12], &[1, 2, 3, 4, 5, 0, 0, 0]);
        assert_eq!(&out[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn a_frame_that_does_not_fit_the_buffer_is_refused_not_truncated() {
        let mut out = [0u8; 10];
        assert_eq!(wrap(&mut out, 0, &[0; 4]), None);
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
}
