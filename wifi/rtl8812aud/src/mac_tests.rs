use crate::fake::Device;
use crate::mac::{self, Fifo};
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

#[derive(Default)]
struct Board {
    device: Device,
    links: Vec<(u32, u32)>,
}

impl Control for Board {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let address = u16::from_le_bytes([setup[2], setup[3]]);
        if setup[0] == 0x40 && address == 0x01E0 {
            let word = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            self.links.push(((word >> 8) & 0xFF, word & 0xFF));
            let stored = word & !((1 << 31) | (1 << 30));
            self.device.registers.insert(0x01E0, stored as u8);
            self.device.registers.insert(0x01E1, (stored >> 8) as u8);
            self.device.registers.insert(0x01E2, (stored >> 16) as u8);
            self.device.registers.insert(0x01E3, (stored >> 24) as u8);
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
fn the_fifo_keeps_the_driver_pages_after_the_boundary() {
    assert_eq!(
        mac::fifo(),
        Fifo {
            pages: 256,
            reserved: 9,
            boundary: 247
        }
    );
}

#[test]
fn the_link_table_chains_each_page_and_closes_the_reserved_ring() {
    let mut board = Board::default();
    mac::link_table_init(&mut Registers::new(&mut board), 247).expect("llt");
    assert_eq!(board.links.first(), Some(&(0, 1)));
    assert!(board.links.contains(&(246, 0xFF)));
    assert!(board.links.contains(&(247, 248)));
    assert_eq!(board.links.last(), Some(&(255, 247)));
    assert_eq!(board.links.len(), 256);
}
