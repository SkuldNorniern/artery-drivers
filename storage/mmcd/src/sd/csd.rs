//! The CSD register, the card's description of its size and layout. Bit numbers are the SD
//! specification's: bit 127 is the first bit a card sends, bit 0 the last.

use super::Error;

/// The card's size in 512-byte blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub blocks: u64,
}

/// Reads bits `high` down to `low` of the 128-bit register, held as four words, most significant
/// first.
pub fn field(csd: &[u32; 4], high: u32, low: u32) -> u32 {
    let mut value = 0;
    for bit in (low..=high).rev() {
        let word = csd[3 - (bit / 32) as usize];
        value = (value << 1) | ((word >> (bit % 32)) & 1);
    }
    value
}

/// Parses the size of a version 1 or version 2 card. Any other structure version is refused, so the
/// driver never guesses a size.
pub fn capacity(csd: &[u32; 4]) -> Result<Capacity, Error> {
    match field(csd, 127, 126) {
        0 => {
            let read_bl_len = field(csd, 83, 80);
            if read_bl_len < 9 {
                return Err(Error::Csd);
            }
            let c_size = u64::from(field(csd, 73, 62));
            let multiplier = 1u64 << (field(csd, 49, 47) + 2);
            let block_len = 1u64 << read_bl_len;
            let bytes = (c_size + 1) * multiplier * block_len;
            Ok(Capacity {
                blocks: bytes / 512,
            })
        }
        1 => {
            let c_size = u64::from(field(csd, 69, 48));
            Ok(Capacity {
                blocks: (c_size + 1) * 1024,
            })
        }
        _ => Err(Error::Csd),
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, capacity, field};

    fn put(csd: &mut [u32; 4], high: u32, low: u32, value: u32) {
        for (offset, bit) in (low..=high).enumerate() {
            let word = 3 - (bit / 32) as usize;
            let mask = 1u32 << (bit % 32);
            if (value >> offset) & 1 != 0 {
                csd[word] |= mask;
            } else {
                csd[word] &= !mask;
            }
        }
    }

    #[test]
    fn a_version_two_csd_reports_its_size_in_512_byte_blocks() {
        let mut csd = [0u32; 4];
        put(&mut csd, 127, 126, 1);
        put(&mut csd, 69, 48, 1000);
        assert_eq!(capacity(&csd).map(|c| c.blocks), Ok(1001 * 1024));
    }

    #[test]
    fn a_version_one_csd_multiplies_size_by_the_multiplier_and_block_length() {
        let mut csd = [0u32; 4];
        put(&mut csd, 83, 80, 9);
        put(&mut csd, 73, 62, 100);
        put(&mut csd, 49, 47, 2);
        assert_eq!(capacity(&csd).map(|c| c.blocks), Ok(101 * 16));
    }

    #[test]
    fn a_csd_with_an_unknown_structure_is_refused_rather_than_sized() {
        let mut csd = [0u32; 4];
        put(&mut csd, 127, 126, 2);
        assert_eq!(capacity(&csd), Err(Error::Csd));
    }

    #[test]
    fn a_field_reads_across_word_boundaries() {
        let csd = [0, 0x1, 0x8000_0000, 0];
        assert_eq!(field(&csd, 64, 63), 0b11);
    }
}
