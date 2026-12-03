use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

const TXFF_BYTES: u32 = 131_072;
const PAGE_BYTES: u32 = 512;
const RSVD_DRIVER_PAGES: u32 = 9;
const LLT_LAST: u32 = 255;
const LLT_INIT: u16 = 0x01E0;
const LLT_WRITE_ACCESS: u32 = 1 << 30;
const LLT_BUSY: u32 = (1 << 31) | (1 << 30);
const LLT_POLL_LIMIT: u32 = 20;
const TXDMA_OFFSET_CHK: u16 = 0x020C;
const DROP_DATA_EN: u32 = 1 << 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    LinkTable,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fifo {
    pub pages: u32,
    pub reserved: u32,
    pub boundary: u32,
}

pub fn fifo() -> Fifo {
    let pages = TXFF_BYTES / PAGE_BYTES;
    let reserved = RSVD_DRIVER_PAGES;
    Fifo {
        pages,
        reserved,
        boundary: pages - reserved,
    }
}

fn link_write<B: Control>(
    registers: &mut Registers<B>,
    address: u32,
    data: u32,
) -> Result<(), Error> {
    let word = LLT_WRITE_ACCESS | (address << 8) | data;
    registers.put(LLT_INIT, 4, word)?;
    for _ in 0..=LLT_POLL_LIMIT {
        if registers.get(LLT_INIT, 4)? & LLT_BUSY == 0 {
            return Ok(());
        }
    }
    Err(Error::LinkTable)
}

pub fn link_table_init<B: Control>(
    registers: &mut Registers<B>,
    boundary: u32,
) -> Result<(), Error> {
    for page in 0..boundary - 1 {
        link_write(registers, page, page + 1)?;
    }
    link_write(registers, boundary - 1, 0xFF)?;
    for page in boundary..LLT_LAST {
        link_write(registers, page, page + 1)?;
    }
    link_write(registers, LLT_LAST, boundary)
}

pub fn drop_data_on_full<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    let value = registers.get(TXDMA_OFFSET_CHK, 4)?;
    registers.put(TXDMA_OFFSET_CHK, 4, value | DROP_DATA_EN)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;

    #[derive(Default)]
    struct Board {
        device: Device,
        links: Vec<(u32, u32)>,
    }

    impl Control for Board {
        fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
            let address = u16::from_le_bytes([setup[2], setup[3]]);
            if setup[0] == 0x40 && address == LLT_INIT {
                let word = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                self.links.push(((word >> 8) & 0xFF, word & 0xFF));
                let stored = (word & !LLT_BUSY).to_le_bytes();
                for (offset, byte) in stored.into_iter().enumerate() {
                    self.device.registers.insert(address + offset as u16, byte);
                }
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
    fn link_table_init_addresses_every_page_exactly_once() {
        let mut board = Board::default();
        link_table_init(&mut Registers::new(&mut board), 247).expect("llt");
        let mut pages: Vec<u32> = board.links.iter().map(|&(page, _)| page).collect();
        pages.sort_unstable();
        assert_eq!(pages, (0..256).collect::<Vec<u32>>());
    }
}
