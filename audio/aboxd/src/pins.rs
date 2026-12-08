//! The pin registers aboxd may touch. Both pinctrl blocks are shared with other drivers: the codec
//! block also holds gpp1, the touch bus pins. Every read and write goes through `NAMED`, so an
//! offset that is not named is refused before it reaches the bus.

use eint::bank::with_pin_field;

/// A pinctrl block. The codec block is at 0x10430000 and the amp block at 0x10830000.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Codec,
    Amp,
}

/// One register of a pinctrl block: the block and the offset from its base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    pub block: Block,
    pub offset: u64,
}

/// Control register of gpp0 in the codec block, which holds the codec SPI pins.
pub const CODEC_GPP0_CON: Register = Register {
    block: Block::Codec,
    offset: 0x00,
};
/// Control and data registers of gpg1 in the codec block, which hold the codec reset on gpg1-0.
pub const CODEC_GPG1_CON: Register = Register {
    block: Block::Codec,
    offset: 0xA0,
};
pub const CODEC_GPG1_DAT: Register = Register {
    block: Block::Codec,
    offset: 0xA4,
};
/// Control register of gpp4 in the amp block, which holds the amp I2C pins.
pub const AMP_GPP4_CON: Register = Register {
    block: Block::Amp,
    offset: 0x00,
};

/// Every register aboxd reads or writes. Anything else, including gpp1 of the codec block, is refused.
pub const NAMED: [Register; 4] = [CODEC_GPP0_CON, CODEC_GPG1_CON, CODEC_GPG1_DAT, AMP_GPP4_CON];

/// Pins and functions. Function 2 is the SPI and I2C function of these pins, and function 1 is output.
pub const CODEC_SPI_PINS: [u8; 4] = [4, 5, 6, 7];
pub const SPI_FUNCTION: u32 = 0x2;
pub const CODEC_RESET_PIN: u8 = 0;
pub const OUTPUT_FUNCTION: u32 = 0x1;
pub const AMP_I2C_PINS: [u8; 2] = [4, 5];
pub const I2C_FUNCTION: u32 = 0x2;

pub trait Registers {
    fn get(&mut self, register: Register) -> Option<u32>;
    fn put(&mut self, register: Register, value: u32) -> bool;
}

fn read(registers: &mut impl Registers, register: Register) -> Option<u32> {
    if !NAMED.contains(&register) {
        return None;
    }
    registers.get(register)
}

fn write(registers: &mut impl Registers, register: Register, value: u32) -> bool {
    NAMED.contains(&register) && registers.put(register, value)
}

/// Sets the function field of each pin in a control register and reads it back. True only when the
/// read-back holds exactly the value written.
pub fn mux(registers: &mut impl Registers, control: Register, pins: &[u8], function: u32) -> bool {
    let Some(before) = read(registers, control) else {
        return false;
    };
    let value = pins
        .iter()
        .fold(before, |acc, pin| with_pin_field(acc, *pin, function));
    write(registers, control, value) && read(registers, control) == Some(value)
}

/// Drives the codec reset line high, which releases the codec as the stock state does. The level is
/// written before the pin becomes an output, so the line never drives low on the way.
pub fn release_codec_reset(registers: &mut impl Registers) -> bool {
    let Some(data) = read(registers, CODEC_GPG1_DAT) else {
        return false;
    };
    write(registers, CODEC_GPG1_DAT, data | (1 << CODEC_RESET_PIN))
        && mux(
            registers,
            CODEC_GPG1_CON,
            &[CODEC_RESET_PIN],
            OUTPUT_FUNCTION,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bank of registers that records every access, so a test can see what was touched.
    #[derive(Default)]
    struct Device {
        cells: Vec<(Register, u32)>,
        reads: Vec<Register>,
        writes: Vec<Register>,
    }

    impl Registers for Device {
        fn get(&mut self, register: Register) -> Option<u32> {
            self.reads.push(register);
            Some(
                self.cells
                    .iter()
                    .find(|(cell, _)| *cell == register)
                    .map_or(0, |(_, value)| *value),
            )
        }

        fn put(&mut self, register: Register, value: u32) -> bool {
            self.writes.push(register);
            match self.cells.iter_mut().find(|(cell, _)| *cell == register) {
                Some(cell) => cell.1 = value,
                None => self.cells.push((register, value)),
            }
            true
        }
    }

    fn value(device: &Device, register: Register) -> u32 {
        device
            .cells
            .iter()
            .find(|(cell, _)| *cell == register)
            .map_or(0, |(_, value)| *value)
    }

    #[test]
    fn no_register_outside_the_named_table_is_read_or_written() {
        for block in [Block::Codec, Block::Amp] {
            for offset in (0..0x200).step_by(4) {
                let register = Register { block, offset };
                if NAMED.contains(&register) {
                    continue;
                }
                let mut device = Device::default();
                assert!(!mux(&mut device, register, &[4, 5], 2));
                assert!(device.writes.is_empty());
                assert!(device.reads.is_empty());
            }
        }
    }

    #[test]
    fn the_codec_gpp1_control_register_is_refused_even_for_its_own_pins() {
        let gpp1 = Register {
            block: Block::Codec,
            offset: 0x20,
        };
        let mut device = Device::default();
        assert!(!mux(&mut device, gpp1, &[4, 5], 2));
        assert!(device.writes.is_empty());
    }

    #[test]
    fn the_bring_up_writes_only_the_named_registers_and_sets_the_reset_level_first() {
        let mut device = Device::default();
        assert!(mux(
            &mut device,
            CODEC_GPP0_CON,
            &CODEC_SPI_PINS,
            SPI_FUNCTION
        ));
        assert!(release_codec_reset(&mut device));
        assert!(mux(&mut device, AMP_GPP4_CON, &AMP_I2C_PINS, I2C_FUNCTION));

        assert!(
            device
                .writes
                .iter()
                .all(|register| NAMED.contains(register))
        );
        assert_eq!(
            device.writes,
            [CODEC_GPP0_CON, CODEC_GPG1_DAT, CODEC_GPG1_CON, AMP_GPP4_CON]
        );
        assert_eq!(value(&device, CODEC_GPP0_CON) >> 16, 0x2222);
        assert_eq!(value(&device, CODEC_GPG1_DAT) & 1, 1);
        assert_eq!(value(&device, CODEC_GPG1_CON) & 0xF, OUTPUT_FUNCTION);
    }
}
