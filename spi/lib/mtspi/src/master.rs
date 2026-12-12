use crate::register as reg;

/// Register access of the controller, the offset is relative to the controller window.
pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Register,
    PacketLength,
}

pub struct Master<R> {
    regs: R,
}

impl<R: Registers> Master<R> {
    pub fn new(regs: R) -> Self {
        Self { regs }
    }

    /// Pulses the command reset bit. The bit is set and then cleared, so the controller is left
    /// running from its reset state and reads back that the clear took effect.
    pub fn reset(&mut self) -> Result<(), Error> {
        self.put(reg::CMD, reg::CMD_RST)?;
        self.put(reg::CMD, 0)?;
        if self.get(reg::CMD)? & reg::CMD_RST != 0 {
            return Err(Error::Register);
        }
        Ok(())
    }

    /// Sets the packet length of the next transfer, keeping the other CFG1 bits.
    pub fn set_packet_length(&mut self, length: u32) -> Result<(), Error> {
        let cfg1 = self.get(reg::CFG1)?;
        let value = reg::with_packet_length(cfg1, length).ok_or(Error::PacketLength)?;
        self.put(reg::CFG1, value)
    }

    fn get(&mut self, offset: u32) -> Result<u32, Error> {
        self.regs.get(offset).ok_or(Error::Register)
    }

    fn put(&mut self, offset: u32, value: u32) -> Result<(), Error> {
        if self.regs.put(offset, value) {
            Ok(())
        } else {
            Err(Error::Register)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A controller window that holds the registers the library writes.
    struct Model {
        regs: [u32; 0x44 / 4],
        refuse_writes: bool,
    }

    impl Model {
        fn new() -> Self {
            Self {
                regs: [0; 0x44 / 4],
                refuse_writes: false,
            }
        }
    }

    impl Registers for Model {
        fn get(&mut self, offset: u32) -> Option<u32> {
            self.regs.get(offset as usize / 4).copied()
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            if self.refuse_writes {
                return false;
            }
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
    fn a_reset_pulse_leaves_the_command_reset_bit_clear_at_the_end() {
        let mut master = Master::new(Model::new());
        master.reset().expect("the reset pulse completes");
        assert_eq!(master.regs.regs[reg::CMD as usize / 4] & reg::CMD_RST, 0);
    }

    #[test]
    fn a_reset_pulse_reports_a_refused_write() {
        let mut model = Model::new();
        model.refuse_writes = true;
        let mut master = Master::new(model);
        assert_eq!(master.reset(), Err(Error::Register));
    }

    #[test]
    fn the_packet_length_lands_in_bits_31_to_16_and_keeps_the_other_bits() {
        let mut model = Model::new();
        model.regs[reg::CFG1 as usize / 4] = 0x0000_00ff;
        let mut master = Master::new(model);
        master.set_packet_length(0x1234).expect("fits the field");
        assert_eq!(master.regs.regs[reg::CFG1 as usize / 4], 0x1234_00ff);
    }

    #[test]
    fn a_packet_length_wider_than_the_field_is_refused_without_a_write() {
        let mut master = Master::new(Model::new());
        assert_eq!(master.set_packet_length(0x1_0000), Err(Error::PacketLength));
        assert_eq!(master.regs.regs[reg::CFG1 as usize / 4], 0);
    }
}
