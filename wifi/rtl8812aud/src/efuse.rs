use crate::phy::{Context, INTERFACE_USB};
use rtlusb::bus::Registers;
use rtlusb::efuse::{Error as MapError, decode as decode_map};
use usbgrant::bus::{Control, Fault};

pub const PHYSICAL_BYTES: usize = 512;
pub const LOGICAL_BYTES: usize = 512;

const EFUSE_ACCESS: u16 = 0x00CF;
const ACCESS_ON: u8 = 0x69;
const ACCESS_OFF: u8 = 0x00;
const SYS_FUNC_EN: u16 = 0x0002;
const FEN_ELDR: u16 = 1 << 12;
const SYS_CLKR: u16 = 0x0008;
const LOADER_CLOCK: u16 = 1 << 5;
const ANALOG_8M: u16 = 1 << 1;
const LDO_EFUSE_CTRL: u16 = 0x0034;
const BANK_MASK: u32 = 0x300;
const EFUSE_CTRL: u16 = 0x0030;
const DATA_READY: u32 = 1 << 31;
const ADDR_SHIFT: u32 = 8;
const ADDR_MASK: u32 = 0x3FF;
const DATA_MASK: u32 = 0xFF;
const POLL_LIMIT: u32 = 1_000_000;

const RFE_OPTION: usize = 0xCA;
const PA_TYPE: usize = 0xBC;
const LNA_TYPE_2G: usize = 0xBD;
const LNA_TYPE_5G: usize = 0xBF;
const RF_BOARD_OPTION: usize = 0xC1;
const MAC_ADDRESS: usize = 0xD7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Poll,
    Map,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

fn set16<B: Control>(registers: &mut Registers<B>, address: u16, bits: u16) -> Result<(), Fault> {
    let mut value = [0u8; 2];
    registers.read(address, &mut value)?;
    let value = u16::from_le_bytes(value) | bits;
    registers.write(address, &value.to_le_bytes())
}

pub fn grant<B: Control>(registers: &mut Registers<B>, on: bool) -> Result<(), Fault> {
    if on {
        registers.write(EFUSE_ACCESS, &[ACCESS_ON])?;
        set16(registers, SYS_FUNC_EN, FEN_ELDR)?;
        set16(registers, SYS_CLKR, LOADER_CLOCK | ANALOG_8M)
    } else {
        registers.write(EFUSE_ACCESS, &[ACCESS_OFF])
    }
}

pub fn read_physical<B: Control>(
    registers: &mut Registers<B>,
    out: &mut [u8; PHYSICAL_BYTES],
) -> Result<(), Error> {
    let bank = registers.get(LDO_EFUSE_CTRL, 4)?;
    registers.put(LDO_EFUSE_CTRL, 4, bank & !BANK_MASK)?;
    let mut control_word = registers.get(EFUSE_CTRL, 4)?;
    for (address, byte) in out.iter_mut().enumerate() {
        control_word &= !(DATA_MASK | (ADDR_MASK << ADDR_SHIFT));
        control_word |= ((address as u32) & ADDR_MASK) << ADDR_SHIFT;
        registers.put(EFUSE_CTRL, 4, control_word & !DATA_READY)?;
        let mut ready = false;
        for _ in 0..POLL_LIMIT {
            control_word = registers.get(EFUSE_CTRL, 4)?;
            if control_word & DATA_READY != 0 {
                ready = true;
                break;
            }
        }
        if !ready {
            return Err(Error::Poll);
        }
        *byte = (control_word & DATA_MASK) as u8;
    }
    Ok(())
}

pub fn decode(physical: &[u8]) -> Result<[u8; LOGICAL_BYTES], Error> {
    decode_map(physical.len(), |at| {
        physical.get(at).copied().ok_or(MapError::Layout)
    })
    .map_err(|_| Error::Map)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Logical {
    pub rfe_option: u8,
    pub pa_type: u8,
    pub lna_type_2g: u8,
    pub lna_type_5g: u8,
    pub rf_board_option: u8,
    pub mac: [u8; 6],
}

impl Logical {
    pub fn from_map(map: &[u8; LOGICAL_BYTES]) -> Self {
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&map[MAC_ADDRESS..MAC_ADDRESS + 6]);
        Self {
            rfe_option: map[RFE_OPTION],
            pa_type: map[PA_TYPE],
            lna_type_2g: map[LNA_TYPE_2G],
            lna_type_5g: map[LNA_TYPE_5G],
            rf_board_option: map[RF_BOARD_OPTION],
            mac,
        }
    }

    pub fn phy_context(&self, cut: u8) -> Context {
        let ext_pa_2g = self.pa_type & 0x30 == 0x30;
        let ext_lna_2g = self.lna_type_2g & 0x88 == 0x88;
        let ext_pa_5g = self.pa_type & 0x03 == 0x03;
        let ext_lna_5g = self.lna_type_5g & 0x88 == 0x88;
        let gpa = if ext_pa_2g {
            ((self.lna_type_2g >> 6) & 1) << 2 | ((self.lna_type_2g >> 2) & 1)
        } else {
            0
        };
        let apa = if ext_pa_5g {
            ((self.lna_type_5g >> 6) & 1) << 2 | ((self.lna_type_5g >> 2) & 1)
        } else {
            0
        };
        let glna = if ext_lna_2g {
            ((self.lna_type_2g >> 4) & 0x03) << 2 | (self.lna_type_2g & 0x03)
        } else {
            0
        };
        let alna = if ext_lna_5g {
            ((self.lna_type_5g >> 4) & 0x03) << 2 | (self.lna_type_5g & 0x03)
        } else {
            0
        };
        let btcoex = self.rf_board_option & 0xE0 == 0x20;
        let rfe = u8::from(ext_lna_2g)
            | u8::from(ext_pa_2g) << 1
            | u8::from(ext_lna_5g) << 2
            | u8::from(ext_pa_5g) << 3
            | u8::from(btcoex) << 4;
        Context {
            cut,
            intf: INTERFACE_USB,
            pkg: 15,
            rfe,
            glna,
            gpa,
            alna,
            apa,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;

    struct Eeprom {
        device: Device,
        bytes: Vec<u8>,
    }

    impl Control for Eeprom {
        fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
            let address = u16::from_le_bytes([setup[2], setup[3]]);
            if setup[0] == 0x40 && address == 0x0030 && data.len() == 4 {
                let word = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                let index = ((word >> 8) & 0x3FF) as usize;
                let byte = u32::from(self.bytes[index]);
                let value = (word & !0xFF) | byte | (1 << 31);
                self.device.registers.insert(0x0030, value as u8);
                self.device.registers.insert(0x0031, (value >> 8) as u8);
                self.device.registers.insert(0x0032, (value >> 16) as u8);
                self.device.registers.insert(0x0033, (value >> 24) as u8);
                return Ok(4);
            }
            self.device.control(setup, data)
        }

        fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
            Ok(())
        }

        fn pause(&mut self, _: u32) {}
    }

    #[test]
    fn read_physical_returns_every_byte_of_the_map() {
        let bytes: Vec<u8> = (0..PHYSICAL_BYTES)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut board = Eeprom {
            device: Device::default(),
            bytes: bytes.clone(),
        };
        let mut out = [0u8; PHYSICAL_BYTES];
        read_physical(&mut Registers::new(&mut board), &mut out).expect("read");
        assert_eq!(out.as_slice(), bytes.as_slice());
    }

    #[test]
    fn decode_refuses_a_block_past_the_logical_map() {
        let physical = [0xF0, 0x11, 0x22];
        assert_eq!(decode(&physical), Err(Error::Map));
    }
}
