//! The SCSI commands a UFS logical unit serves, and the replies this driver reads.

pub const GOOD: u8 = 0x00;
pub const MIN_BLOCK: u32 = 512;

const INQUIRY: u8 = 0x12;
const READ_CAPACITY_16: u8 = 0x9E;
const READ_10: u8 = 0x28;
const WRITE_10: u8 = 0x2A;
const READ_16: u8 = 0x88;
const WRITE_16: u8 = 0x8A;
const SYNCHRONIZE_CACHE_10: u8 = 0x35;
const SERVICE_ACTION_READ_CAPACITY_16: u8 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub blocks: u64,
    pub block_size: u32,
}

pub fn inquiry(length: u8) -> [u8; 16] {
    let mut cdb = [0; 16];
    cdb[0] = INQUIRY;
    cdb[4] = length;
    cdb
}

pub fn read_capacity16(length: u32) -> [u8; 16] {
    let mut cdb = [0; 16];
    cdb[0] = READ_CAPACITY_16;
    cdb[1] = SERVICE_ACTION_READ_CAPACITY_16;
    cdb[10..14].copy_from_slice(&length.to_be_bytes());
    cdb
}

pub fn read(lba: u64, blocks: u32) -> [u8; 16] {
    transfer(READ_10, READ_16, lba, blocks)
}

pub fn write(lba: u64, blocks: u32) -> [u8; 16] {
    transfer(WRITE_10, WRITE_16, lba, blocks)
}

pub fn synchronize_cache() -> [u8; 16] {
    let mut cdb = [0; 16];
    cdb[0] = SYNCHRONIZE_CACHE_10;
    cdb
}

/// Ten-byte forms carry a 32-bit LBA and a 16-bit length; anything larger takes the sixteen-byte form.
fn transfer(short: u8, long: u8, lba: u64, blocks: u32) -> [u8; 16] {
    let mut cdb = [0; 16];
    match u32::try_from(lba) {
        Ok(lba32) if blocks <= u32::from(u16::MAX) => {
            cdb[0] = short;
            cdb[2..6].copy_from_slice(&lba32.to_be_bytes());
            cdb[7..9].copy_from_slice(&(blocks as u16).to_be_bytes());
        }
        _ => {
            cdb[0] = long;
            cdb[2..10].copy_from_slice(&lba.to_be_bytes());
            cdb[10..14].copy_from_slice(&blocks.to_be_bytes());
        }
    }
    cdb
}

/// Parses a READ CAPACITY(16) reply. A block size that is not a power of two of at least 512 bytes,
/// or a last LBA of the largest value, is refused.
pub fn capacity(reply: &[u8]) -> Option<Capacity> {
    if reply.len() < 12 {
        return None;
    }
    let last = u64::from_be_bytes(reply[0..8].try_into().ok()?);
    let block_size = u32::from_be_bytes(reply[8..12].try_into().ok()?);
    if block_size < MIN_BLOCK || !block_size.is_power_of_two() {
        return None;
    }
    Some(Capacity {
        blocks: last.checked_add(1)?,
        block_size,
    })
}

#[cfg(test)]
mod tests {
    use super::{Capacity, capacity, read, read_capacity16};

    #[test]
    fn a_read_capacity_reply_gives_the_block_count_and_block_length() {
        let mut reply = [0u8; 32];
        reply[0..8].copy_from_slice(&31_240_191u64.to_be_bytes());
        reply[8..12].copy_from_slice(&4096u32.to_be_bytes());
        assert_eq!(
            capacity(&reply),
            Some(Capacity {
                blocks: 31_240_192,
                block_size: 4096
            })
        );
    }

    #[test]
    fn a_read_capacity_reply_with_an_odd_block_length_is_refused() {
        let mut reply = [0u8; 32];
        reply[8..12].copy_from_slice(&520u32.to_be_bytes());
        assert_eq!(capacity(&reply), None);
        assert_eq!(capacity(&reply[..11]), None);
    }

    #[test]
    fn a_read_past_the_ten_byte_range_takes_the_sixteen_byte_form() {
        let short = read(0x1234, 8);
        assert_eq!(short[0], 0x28);
        let long = read(1 << 32, 8);
        assert_eq!(long[0], 0x88);
        assert_eq!(&long[2..10], &(1u64 << 32).to_be_bytes());
        assert_eq!(read_capacity16(4096)[10..14], 4096u32.to_be_bytes());
    }
}
