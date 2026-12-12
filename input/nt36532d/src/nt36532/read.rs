use crate::mtspi::master::{Error, Master, Registers};

use super::report::READ_BYTES;

/// Reads one touch report as a full-duplex transfer of `READ_BYTES`, with a zero command byte.
/// The answer is in `out`: its first byte is the controller's dummy byte and the report follows.
pub fn report<R: Registers, C: FnMut() -> u64>(
    master: &mut Master<R, C>,
    out: &mut [u8; READ_BYTES],
) -> Result<(), Error> {
    let command = [0u8; READ_BYTES];
    master.transfer(&command, out)
}

#[cfg(test)]
mod tests {
    use crate::mtspi::register as reg;

    use super::*;
    use crate::nt36532::report::{REPORT_BYTES, parse};

    /// A controller that answers each started word with the next word of a canned answer.
    struct Canned {
        regs: [u32; 0x44 / 4],
        words: [u32; READ_BYTES.div_ceil(4)],
        next: usize,
    }

    impl Canned {
        fn answering(answer: &[u8; READ_BYTES]) -> Self {
            let mut words = [0u32; READ_BYTES.div_ceil(4)];
            for (word, chunk) in words.iter_mut().zip(answer.chunks(4)) {
                let mut bytes = [0u8; 4];
                bytes[..chunk.len()].copy_from_slice(chunk);
                *word = u32::from_le_bytes(bytes);
            }
            Self {
                regs: [0; 0x44 / 4],
                words,
                next: 0,
            }
        }
    }

    impl Registers for Canned {
        fn get(&mut self, offset: u32) -> Option<u32> {
            match offset {
                reg::STATUS0 => Some(0),
                reg::STATUS1 => Some(1),
                reg::RX_DATA => {
                    let word = self.words.get(self.next).copied()?;
                    self.next += 1;
                    Some(word)
                }
                _ => self.regs.get(offset as usize / 4).copied(),
            }
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            match self.regs.get_mut(offset as usize / 4) {
                Some(slot) => {
                    *slot = value;
                    true
                }
                None => false,
            }
        }
    }

    #[test]
    fn a_read_returns_the_report_after_the_dummy_byte_so_that_it_parses() {
        let mut answer = [0u8; READ_BYTES];
        let mut body = [0u8; REPORT_BYTES];
        body[..6].copy_from_slice(&[(1 << 3) | 1, 0x01, 0x02, 0x03, 0x04, 7]);
        let checksum = body[..64]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte))
            .wrapping_neg();
        body[64] = checksum;
        answer[1..].copy_from_slice(&body);

        let mut out = [0u8; READ_BYTES];
        let mut master = Master::new(Canned::answering(&answer), || 0);
        report(&mut master, &mut out).expect("the read completes");
        assert_eq!(out, answer);
        let contacts = parse(&out[1..]).expect("the report parses");
        assert_eq!(contacts.iter().count(), 1);
    }
}
