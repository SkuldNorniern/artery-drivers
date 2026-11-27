use crate::fake::Device;
use crate::power::{self, Error};
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

const CARD_STATUS_POLL: u16 = 0x0006;
const CARD_STATUS: u16 = 0x0005;
const CPU_ENABLE: u16 = 0x0003;
const PCI_ONLY: u16 = 0x0301;

#[derive(Default)]
struct Board {
    device: Device,
    writes: Vec<u16>,
    powers_up: bool,
}

impl Control for Board {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let address = u16::from_le_bytes([setup[2], setup[3]]);
        let count = self.device.control(setup, data)?;
        if setup[0] == 0x40 {
            self.writes.push(address);
            if address == CARD_STATUS && data[0] & 0x03 != 0 {
                let stored = self
                    .device
                    .registers
                    .get(&CARD_STATUS)
                    .copied()
                    .unwrap_or(0);
                self.device
                    .registers
                    .insert(CARD_STATUS, stored & !(data[0] & 0x03));
            }
        }
        if setup[0] == 0xC0 && address == CARD_STATUS_POLL && self.powers_up {
            data[0] |= 0x02;
        }
        Ok(count)
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, _: u32) {}
}

#[test]
fn the_card_enable_sequence_leaves_the_cpu_and_mac_enabled() {
    let mut board = Board {
        powers_up: true,
        ..Board::default()
    };
    power::card_enable(&mut Registers::new(&mut board)).expect("card enable");
    assert_eq!(
        board
            .device
            .registers
            .get(&CPU_ENABLE)
            .copied()
            .unwrap_or(0)
            & 0x04,
        0x04
    );
    assert_eq!(
        u16::from_le_bytes([
            board.device.registers.get(&0x0100).copied().unwrap_or(0),
            board.device.registers.get(&0x0101).copied().unwrap_or(0),
        ]),
        0x063F
    );
}

#[test]
fn a_usb_device_never_sees_the_pci_only_steps() {
    let mut board = Board {
        powers_up: true,
        ..Board::default()
    };
    power::card_enable(&mut Registers::new(&mut board)).expect("card enable");
    assert!(!board.writes.contains(&PCI_ONLY));
}

#[test]
fn a_card_that_never_reports_power_up_fails_the_enable() {
    let mut board = Board::default();
    assert_eq!(
        power::card_enable(&mut Registers::new(&mut board)),
        Err(Error::Poll)
    );
}

#[test]
fn a_card_left_running_firmware_is_reset_before_the_power_sequence() {
    let mut board = Board {
        powers_up: true,
        ..Board::default()
    };
    board.device.registers.insert(0x0080, 0x80);
    power::prepare(&mut Registers::new(&mut board)).expect("prepare");
    assert!(board.writes.contains(&0x0080));
    assert!(board.writes.contains(&0x001F));
}

#[test]
fn a_card_without_firmware_running_is_left_as_found() {
    let mut board = Board::default();
    power::prepare(&mut Registers::new(&mut board)).expect("prepare");
    assert!(!board.writes.contains(&0x0080));
    assert!(board.writes.contains(&0x001F));
}
