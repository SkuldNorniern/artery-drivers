use usbgrant::bus::{Control, Fault, setup};

const REQUEST_REGISTER: u8 = 0x05;
const VENDOR_READ: u8 = 0xC0;
const VENDOR_WRITE: u8 = 0x40;
pub const BLOCK_BYTES: usize = 196;

pub struct Registers<B> {
    pub bus: B,
}

impl<B: Control> Registers<B> {
    pub const fn new(bus: B) -> Self {
        Self { bus }
    }

    pub fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Fault> {
        let request = setup(VENDOR_READ, REQUEST_REGISTER, address, 0, out.len() as u16);
        match self.bus.control(request, out) {
            Ok(count) if count == out.len() => Ok(()),
            _ => Err(Fault::Stalled),
        }
    }

    pub fn write(&mut self, address: u16, bytes: &[u8]) -> Result<(), Fault> {
        let mut block = [0u8; BLOCK_BYTES];
        let Some(copy) = block.get_mut(..bytes.len()) else {
            return Err(Fault::Stalled);
        };
        copy.copy_from_slice(bytes);
        let request = setup(
            VENDOR_WRITE,
            REQUEST_REGISTER,
            address,
            0,
            bytes.len() as u16,
        );
        self.bus.control(request, copy).map(drop)
    }

    pub fn get(&mut self, address: u16, width: usize) -> Result<u32, Fault> {
        let mut bytes = [0u8; 4];
        self.read(address, bytes.get_mut(..width).ok_or(Fault::Stalled)?)?;
        Ok(u32::from_le_bytes(bytes))
    }

    pub fn put(&mut self, address: u16, width: usize, value: u32) -> Result<(), Fault> {
        self.write(
            address,
            value.to_le_bytes().get(..width).ok_or(Fault::Stalled)?,
        )
    }

    pub fn update(
        &mut self,
        address: u16,
        width: usize,
        clear: u32,
        set: u32,
    ) -> Result<(), Fault> {
        let value = self.get(address, width)?;
        self.put(address, width, value & !clear | set)
    }

    pub fn poll(
        &mut self,
        address: u16,
        width: usize,
        (mask, expected): (u32, u32),
        tries: u32,
    ) -> Result<bool, Fault> {
        for _ in 0..tries {
            if self.get(address, width)? & mask == expected {
                return Ok(true);
            }
            self.bus.pause(1000);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Chip, Event};

    #[test]
    fn register_read_assembles_little_endian_bytes_at_the_addressed_offset() {
        let mut chip = Chip::new();
        chip.registers[0x0608] = 0x34;
        chip.registers[0x0609] = 0x12;
        let mut registers = Registers::new(chip);
        assert_eq!(registers.get(0x0608, 2), Ok(0x1234));
    }

    #[test]
    fn register_write_sends_little_endian_bytes_at_the_requested_width() {
        let mut registers = Registers::new(Chip::new());
        registers.put(0x0610, 4, 0x0403_0201).unwrap();
        registers.put(0x0620, 1, 0x7F).unwrap();
        assert_eq!(
            registers.bus.writes(),
            [(0x0610, vec![1, 2, 3, 4]), (0x0620, vec![0x7F])]
        );
    }

    #[test]
    fn update_changes_only_the_bits_its_masks_select() {
        let mut chip = Chip::new();
        chip.registers[0x0100] = 0b1010_1010;
        let mut registers = Registers::new(chip);
        registers
            .update(0x0100, 1, 0b0000_1111, 0b0101_0000)
            .unwrap();
        assert_eq!(registers.get(0x0100, 1), Ok(0b1111_0000));
    }

    #[test]
    fn width_other_than_one_two_or_four_is_refused_without_a_transfer() {
        let mut registers = Registers::new(Chip::new());
        assert!(registers.get(0x0100, 5).is_err());
        assert!(registers.put(0x0100, 5, 1).is_err());
        assert!(registers.bus.events.is_empty());
    }

    #[test]
    fn write_larger_than_the_transfer_limit_is_refused() {
        let mut registers = Registers::new(Chip::new());
        assert!(registers.write(0x1000, &[0; BLOCK_BYTES]).is_ok());
        assert!(registers.write(0x1000, &[0; BLOCK_BYTES + 1]).is_err());
    }

    #[test]
    fn poll_that_never_matches_pauses_between_reads_and_times_out() {
        let mut registers = Registers::new(Chip::new());
        assert_eq!(registers.poll(0x0005, 1, (1, 1), 3), Ok(false));
        let pauses = registers
            .bus
            .events
            .iter()
            .filter(|event| matches!(event, Event::Pause(_)))
            .count();
        assert_eq!(pauses, 3);
    }

    #[test]
    fn failed_register_read_is_a_fault_not_a_zero() {
        let mut chip = Chip::new();
        chip.fail_reads = true;
        let mut registers = Registers::new(chip);
        assert!(registers.get(0x0100, 1).is_err());
    }
}
