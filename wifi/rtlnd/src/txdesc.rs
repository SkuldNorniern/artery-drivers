pub const BYTES: usize = 32;
pub const QUEUE_BEST_EFFORT: u8 = 0x00;
pub const QUEUE_MANAGEMENT: u8 = 0x12;
const WORDS: usize = BYTES / 4;
const CHECKSUM_AT: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub length: u16,
    pub broadcast: bool,
    pub queue: u8,
    pub rate: u8,
    pub sequence: u16,
}

fn put(words: &mut [u32; WORDS], word: usize, shift: u32, bits: u32, value: u32) {
    let mask = (1u32 << bits) - 1;
    words[word] = words[word] & !(mask << shift) | (value & mask) << shift;
}

pub fn checksum(descriptor: &[u8; BYTES]) -> u16 {
    descriptor
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .filter(|(index, _)| index * 2 != CHECKSUM_AT)
        .fold(0u16, |sum, (_, pair)| {
            sum ^ u16::from_le_bytes([pair[0], pair[1]])
        })
}

impl Descriptor {
    pub fn encode(&self, out: &mut [u8; BYTES]) {
        let mut words = [0u32; WORDS];
        put(&mut words, 0, 0, 16, u32::from(self.length));
        put(&mut words, 0, 16, 8, BYTES as u32);
        put(&mut words, 0, 24, 1, u32::from(self.broadcast));
        put(&mut words, 0, 26, 1, 1);
        put(&mut words, 0, 27, 1, 1);
        put(&mut words, 0, 31, 1, 1);
        put(&mut words, 1, 8, 5, u32::from(self.queue));
        put(&mut words, 3, 16, 12, u32::from(self.sequence));
        put(&mut words, 4, 8, 1, 1);
        put(&mut words, 5, 0, 6, u32::from(self.rate));
        for (index, word) in words.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let sum = checksum(out);
        out[CHECKSUM_AT..CHECKSUM_AT + 2].copy_from_slice(&sum.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txdesc_checksum_excludes_its_own_field_and_xors_to_zero() {
        let descriptor = Descriptor {
            length: 0x123,
            broadcast: true,
            queue: QUEUE_MANAGEMENT,
            rate: 0x08,
            sequence: 0xABC,
        };
        let mut bytes = [0u8; BYTES];
        descriptor.encode(&mut bytes);
        let all = bytes.as_chunks::<2>().0.iter().fold(0u16, |sum, pair| {
            sum ^ u16::from_le_bytes([pair[0], pair[1]])
        });
        assert_eq!(all, 0);
        let mut blank = bytes;
        blank[CHECKSUM_AT..CHECKSUM_AT + 2].fill(0);
        assert_eq!(
            checksum(&blank),
            u16::from_le_bytes([bytes[CHECKSUM_AT], bytes[CHECKSUM_AT + 1]])
        );
    }
}
