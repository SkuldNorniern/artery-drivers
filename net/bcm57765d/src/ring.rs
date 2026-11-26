pub const SEND_RING: u32 = 512;
pub const STANDARD_RING: u32 = 512;
pub const RETURN_RING: u32 = 512;
pub const SEND_DESCRIPTOR_BYTES: usize = 16;
pub const RECEIVE_DESCRIPTOR_BYTES: usize = 32;

const FLAG_END: u32 = 0x0004;
const FLAG_ERROR: u32 = 0x0400;
const OPAQUE_STANDARD: u32 = 0x0001_0000;
const OPAQUE_RING_MASK: u32 = 0x0007_0000;
const OPAQUE_INDEX_MASK: u32 = 0x0000_FFFF;
const ERROR_MASK: u32 = 0x0001_0000
    | 0x0002_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x0020_0000
    | 0x0040_0000
    | 0x0080_0000
    | 0x0100_0000;
const FRAME_CHECK_BYTES: u16 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    index: u32,
    size: u32,
}

impl Cursor {
    pub const fn new(size: u32) -> Self {
        Self { index: 0, size }
    }

    pub const fn index(&self) -> u32 {
        self.index
    }

    pub const fn size(&self) -> u32 {
        self.size
    }

    pub const fn advance(&mut self) {
        self.index = (self.index + 1) % self.size;
    }

    pub const fn pending(&self, producer: u32) -> u32 {
        (producer + self.size - self.index) % self.size
    }

    pub const fn is_full(&self, consumer: u32) -> bool {
        (self.index + 1) % self.size == consumer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    NotStandardRing,
    FrameError,
    TooShort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub slot: u16,
    pub length: u16,
}

fn put(out: &mut [u8], word: usize, value: u32) {
    out[word * 4..word * 4 + 4].copy_from_slice(&value.to_le_bytes());
}

fn get(raw: &[u8], word: usize) -> u32 {
    u32::from_le_bytes([
        raw[word * 4],
        raw[word * 4 + 1],
        raw[word * 4 + 2],
        raw[word * 4 + 3],
    ])
}

pub fn encode_receive(
    out: &mut [u8; RECEIVE_DESCRIPTOR_BYTES],
    device: u64,
    buffer: u16,
    slot: u16,
) {
    put(out, 0, (device >> 32) as u32);
    put(out, 1, device as u32);
    put(out, 2, u32::from(buffer));
    put(out, 3, FLAG_END);
    put(out, 4, 0);
    put(out, 5, 0);
    put(out, 6, 0);
    put(out, 7, OPAQUE_STANDARD | u32::from(slot));
}

pub fn decode_return(raw: &[u8; RECEIVE_DESCRIPTOR_BYTES]) -> Result<Completion, Fault> {
    let opaque = get(raw, 7);
    if opaque & OPAQUE_RING_MASK != OPAQUE_STANDARD {
        return Err(Fault::NotStandardRing);
    }
    let slot = (opaque & OPAQUE_INDEX_MASK) as u16;
    if get(raw, 3) & FLAG_ERROR != 0 || get(raw, 4) & ERROR_MASK != 0 {
        return Err(Fault::FrameError);
    }
    let length = (get(raw, 2) & 0xFFFF) as u16;
    let length = length
        .checked_sub(FRAME_CHECK_BYTES)
        .ok_or(Fault::TooShort)?;
    Ok(Completion { slot, length })
}

pub fn encode_send(out: &mut [u8; SEND_DESCRIPTOR_BYTES], device: u64, length: u16) {
    put(out, 0, (device >> 32) as u32);
    put(out, 1, device as u32);
    put(out, 2, (u32::from(length) << 16) | FLAG_END);
    put(out, 3, 0);
}

pub const fn standard_rcb_flags(buffer_bytes: u32) -> u32 {
    (STANDARD_RING << 16) | (buffer_bytes << 2)
}

pub const fn ring_rcb_flags(entries: u32) -> u32 {
    entries << 16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive_entry(opaque: u32, length: u32, flags: u32, errors: u32) -> [u8; 32] {
        let mut raw = [0u8; 32];
        put(&mut raw, 2, length);
        put(&mut raw, 3, flags);
        put(&mut raw, 4, errors);
        put(&mut raw, 7, opaque);
        raw
    }

    #[test]
    fn a_posted_receive_buffer_names_its_slot_in_the_opaque_word() {
        let mut raw = [0u8; 32];
        encode_receive(&mut raw, 0x1_2345_6000, 1536, 7);
        assert_eq!(get(&raw, 0), 1);
        assert_eq!(get(&raw, 1), 0x2345_6000);
        assert_eq!(get(&raw, 2), 1536);
        assert_eq!(get(&raw, 3), FLAG_END);
        assert_eq!(get(&raw, 7), OPAQUE_STANDARD | 7);
    }

    #[test]
    fn a_return_entry_gives_back_the_slot_and_the_length_without_the_frame_check() {
        let raw = receive_entry(OPAQUE_STANDARD | 9, 64, FLAG_END, 0);
        assert_eq!(
            decode_return(&raw),
            Ok(Completion {
                slot: 9,
                length: 60
            })
        );
    }

    #[test]
    fn a_return_entry_flagged_with_a_frame_error_is_a_fault() {
        let flagged = receive_entry(OPAQUE_STANDARD, 64, FLAG_END | FLAG_ERROR, 0);
        assert_eq!(decode_return(&flagged), Err(Fault::FrameError));
        let crc = receive_entry(OPAQUE_STANDARD, 64, FLAG_END, 0x0001_0000);
        assert_eq!(decode_return(&crc), Err(Fault::FrameError));
    }

    #[test]
    fn a_return_entry_from_another_ring_is_refused() {
        let raw = receive_entry(0x0002_0000 | 1, 64, FLAG_END, 0);
        assert_eq!(decode_return(&raw), Err(Fault::NotStandardRing));
    }

    #[test]
    fn a_return_entry_shorter_than_the_frame_check_is_refused() {
        let raw = receive_entry(OPAQUE_STANDARD, 3, FLAG_END, 0);
        assert_eq!(decode_return(&raw), Err(Fault::TooShort));
    }

    #[test]
    fn a_send_descriptor_carries_the_length_in_the_upper_half_and_marks_the_end() {
        let mut raw = [0u8; 16];
        encode_send(&mut raw, 0xABCD_0000_1000, 60);
        assert_eq!(get(&raw, 0), 0xABCD);
        assert_eq!(get(&raw, 1), 0x0000_1000);
        assert_eq!(get(&raw, 2), (60 << 16) | FLAG_END);
    }

    #[test]
    fn a_cursor_wraps_at_the_ring_size_and_counts_pending_entries_across_the_wrap() {
        let mut cursor = Cursor::new(8);
        for _ in 0..7 {
            cursor.advance();
        }
        assert_eq!(cursor.index(), 7);
        assert_eq!(cursor.pending(2), 3);
        cursor.advance();
        assert_eq!(cursor.index(), 0);
        assert_eq!(cursor.size(), 8);
    }

    #[test]
    fn a_send_ring_is_full_one_entry_before_the_consumer() {
        let mut cursor = Cursor::new(4);
        cursor.advance();
        cursor.advance();
        assert!(!cursor.is_full(0));
        cursor.advance();
        assert!(cursor.is_full(0));
    }

    #[test]
    fn the_standard_ring_control_block_packs_ring_size_and_buffer_size() {
        assert_eq!(standard_rcb_flags(1536), (512 << 16) | (1536 << 2));
        assert_eq!(ring_rcb_flags(512), 512 << 16);
    }
}
