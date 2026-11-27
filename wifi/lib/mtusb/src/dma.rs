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
