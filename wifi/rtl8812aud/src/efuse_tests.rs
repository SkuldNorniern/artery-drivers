use crate::efuse::{self, Error, LOGICAL_BYTES, Logical, PHYSICAL_BYTES};
use crate::fake::Device;
use crate::phy::INTERFACE_USB;
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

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
fn the_physical_map_is_read_one_address_at_a_time() {
    let bytes: Vec<u8> = (0..PHYSICAL_BYTES)
        .map(|index| (index % 251) as u8)
        .collect();
    let mut board = Eeprom {
        device: Device::default(),
        bytes: bytes.clone(),
    };
    let mut out = [0u8; PHYSICAL_BYTES];
    efuse::read_physical(&mut Registers::new(&mut board), &mut out).expect("read");
    assert_eq!(out.as_slice(), bytes.as_slice());
}

#[test]
fn a_block_header_writes_only_the_words_its_enable_bits_leave_clear() {
    let physical = [0x0E, 0xAA, 0xBB, 0xFF];
    let logical = efuse::decode(&physical).expect("decode");
    assert_eq!(logical[0], 0xAA);
    assert_eq!(logical[1], 0xBB);
    assert_eq!(logical[2], 0xFF);
}

#[test]
fn a_block_past_the_logical_map_is_refused() {
    let physical = [0xF0, 0x11, 0x22];
    assert_eq!(efuse::decode(&physical), Err(Error::Map));
}

#[test]
fn the_mac_address_is_read_from_its_logical_offset() {
    let mut map = [0xFFu8; LOGICAL_BYTES];
    map[0xD7..0xDD].copy_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    assert_eq!(
        Logical::from_map(&map).mac,
        [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]
    );
}

#[test]
fn an_external_amplifier_pair_sets_its_rfe_bit_and_type() {
    let logical = Logical {
        rfe_option: 0,
        pa_type: 0x03,
        lna_type_2g: 0x88,
        lna_type_5g: 0x00,
        rf_board_option: 0x00,
        mac: [0; 6],
    };
    let context = logical.phy_context(3);
    assert_eq!(context.rfe & 0x01, 0x01);
    assert_eq!(context.cut, 3);
    assert_eq!(context.intf, INTERFACE_USB);
    assert_eq!(context.pkg, 15);
}
