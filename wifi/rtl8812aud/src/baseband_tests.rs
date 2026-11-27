use crate::baseband;
use crate::fake::Device;
use crate::phy::{Context, Entry};
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

#[derive(Default)]
struct Board {
    device: Device,
    writes: Vec<u16>,
    pauses: Vec<u32>,
}

impl Control for Board {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        if setup[0] == 0x40 {
            self.writes.push(u16::from_le_bytes([setup[2], setup[3]]));
        }
        self.device.control(setup, data)
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, microseconds: u32) {
        self.pauses.push(microseconds / 1000);
    }
}

fn word(device: &Device, address: u16) -> u32 {
    let at = |offset: u16| {
        device
            .registers
            .get(&(address + offset))
            .copied()
            .unwrap_or(0)
    };
    u32::from_le_bytes([at(0), at(1), at(2), at(3)])
}

#[test]
fn the_radio_is_enabled_before_the_baseband_tables_load() {
    let mut board = Board::default();
    baseband::bring_up(
        &mut Registers::new(&mut board),
        &Context::default(),
        1,
        0x20,
    )
    .expect("bring up");
    let radio = board
        .writes
        .iter()
        .position(|&address| address == 0x001F)
        .expect("rf control");
    let baseband_write = board
        .writes
        .iter()
        .position(|&address| address == 0x0800)
        .expect("bb");
    assert!(radio < baseband_write);
}

#[test]
fn an_rf_word_carries_its_address_above_twenty_data_bits() {
    let mut board = Board::default();
    let table = [Entry::Rf(0x18, 0x0_1712A)];
    baseband::apply(
        &mut Registers::new(&mut board),
        &table,
        &Context::default(),
        0,
    )
    .expect("apply");
    assert_eq!(
        word(&board.device, 0x0C90),
        ((0x18u32 << 20) | 0x1712A) & 0x0FFF_FFFF
    );
}

#[test]
fn a_sleep_entry_pauses_for_whole_milliseconds_and_at_least_one() {
    let mut board = Board::default();
    let table = [Entry::Sleep(50_000), Entry::Sleep(55)];
    baseband::apply(
        &mut Registers::new(&mut board),
        &table,
        &Context::default(),
        0,
    )
    .expect("apply");
    assert_eq!(board.pauses, vec![50, 1]);
}

#[test]
fn the_crystal_cap_is_written_to_both_fields_of_the_afe_register() {
    let mut board = Board::default();
    baseband::bring_up(
        &mut Registers::new(&mut board),
        &Context::default(),
        1,
        0x05,
    )
    .expect("bring up");
    let value = word(&board.device, 0x002C);
    let cap = 0x05u32 | (0x05 << 6);
    assert_eq!((value >> 19) & 0xFFF, cap);
}
