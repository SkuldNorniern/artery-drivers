use rtlusb::bus::{BLOCK_BYTES, Registers};
use usbgrant::bus::{Control, Fault};

pub const HEADER_BYTES: usize = 32;
const VERSION_OFFSET: usize = 4;
const PAGE_BYTES: usize = 0x1000;
const PAGES_MAX: usize = 8;
const FIRMWARE_START: u16 = 0x1000;
const CHUNK_BYTES: usize = BLOCK_BYTES;
const TRIES: u32 = 10;
const TRY_MS: u32 = 20;

const SYS_FUNC_EN_HIGH: u16 = 0x0003;
const CPU_ENABLE: u8 = 1 << 2;
const RSV_CTRL_HIGH: u16 = 0x001D;
const IO_INTERFACE: u8 = 1 << 0;

const MCUFW_CTRL: u16 = 0x0080;
const MCUFWDL_EN: u8 = 1 << 0;
const FWDL_CHK_RPT: u32 = 1 << 2;
const MCUFWDL_RDY: u32 = 1 << 1;
const WINTINI_RDY: u32 = 1 << 6;
const RAM_DL_SEL: u32 = 1 << 7;
const ROM_DLEN: u32 = 1 << 19;
const ROM_PAGE_SHIFT: u32 = 16;
const ROM_PAGE_MASK: u32 = 0b111 << ROM_PAGE_SHIFT;
const READY: u32 = MCUFWDL_RDY | FWDL_CHK_RPT | WINTINI_RDY | RAM_DL_SEL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Image,
    Transfer,
    Enable,
    Checksum,
    Validate,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

fn read_byte<B: Control>(registers: &mut Registers<B>, address: u16) -> Result<u8, Fault> {
    let mut value = [0u8; 1];
    registers.read(address, &mut value)?;
    Ok(value[0])
}

fn update_byte<B: Control>(
    registers: &mut Registers<B>,
    address: u16,
    set: u8,
    clear: u8,
) -> Result<(), Fault> {
    let value = read_byte(registers, address)?;
    registers.write(address, &[(value & !clear) | set])
}

fn update32<B: Control>(
    registers: &mut Registers<B>,
    address: u16,
    set: u32,
    clear: u32,
) -> Result<(), Fault> {
    let value = registers.get(address, 4)?;
    registers.put(address, 4, (value & !clear) | set)
}

fn cpu<B: Control>(registers: &mut Registers<B>, enable: bool) -> Result<(), Fault> {
    if enable {
        update_byte(registers, RSV_CTRL_HIGH, IO_INTERFACE, 0)?;
        update_byte(registers, SYS_FUNC_EN_HIGH, CPU_ENABLE, 0)
    } else {
        update_byte(registers, SYS_FUNC_EN_HIGH, 0, CPU_ENABLE)?;
        update_byte(registers, RSV_CTRL_HIGH, 0, IO_INTERFACE)
    }
}

fn enter<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    cpu(registers, false)?;
    cpu(registers, true)?;
    for _ in 0..TRIES {
        if read_byte(registers, MCUFW_CTRL)? & MCUFWDL_EN != 0 {
            update32(registers, MCUFW_CTRL, 0, ROM_DLEN)?;
            return Ok(());
        }
        update_byte(registers, MCUFW_CTRL, MCUFWDL_EN, 0)?;
        registers.bus.pause(TRY_MS * 1000);
    }
    Err(Error::Enable)
}

fn leave<B: Control>(registers: &mut Registers<B>) -> Result<(), Fault> {
    update_byte(registers, MCUFW_CTRL, 0, MCUFWDL_EN)
}

fn write_page<B: Control>(
    registers: &mut Registers<B>,
    page: u32,
    data: &[u8],
) -> Result<(), Fault> {
    update32(registers, MCUFW_CTRL, page << ROM_PAGE_SHIFT, ROM_PAGE_MASK)?;
    for (index, chunk) in data.chunks(CHUNK_BYTES).enumerate() {
        let address = FIRMWARE_START + (index * CHUNK_BYTES) as u16;
        registers.write(address, chunk)?;
    }
    Ok(())
}

fn wait_for<B: Control>(
    registers: &mut Registers<B>,
    mask: u32,
    target: u32,
) -> Result<bool, Fault> {
    for _ in 0..TRIES {
        if registers.get(MCUFW_CTRL, 4)? & mask == target {
            return Ok(true);
        }
        registers.bus.pause(TRY_MS * 1000);
    }
    Ok(false)
}

pub fn download<B: Control>(registers: &mut Registers<B>, image: &[u8]) -> Result<(), Error> {
    let body = image
        .get(HEADER_BYTES..)
        .filter(|body| !body.is_empty() && body.len() <= PAGE_BYTES * PAGES_MAX)
        .ok_or(Error::Image)?;
    enter(registers)?;
    update_byte(registers, MCUFW_CTRL, FWDL_CHK_RPT as u8, 0)?;
    for (page, data) in body.chunks(PAGE_BYTES).enumerate() {
        write_page(registers, page as u32, data)?;
    }
    if !wait_for(registers, FWDL_CHK_RPT, FWDL_CHK_RPT)? {
        return Err(Error::Checksum);
    }
    leave(registers)?;
    update32(registers, MCUFW_CTRL, MCUFWDL_RDY, WINTINI_RDY)?;
    cpu(registers, false)?;
    cpu(registers, true)?;
    if !wait_for(registers, READY, READY)? {
        return Err(Error::Validate);
    }
    Ok(())
}

pub fn header_version(image: &[u8]) -> Option<(u16, u8)> {
    let header = image.get(..HEADER_BYTES)?;
    let version = u16::from_le_bytes([header[VERSION_OFFSET], header[VERSION_OFFSET + 1]]);
    Some((version, header[VERSION_OFFSET + 2]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;
    use std::collections::BTreeMap;

    struct Board {
        device: Device,
        writes: Vec<(u16, Vec<u8>)>,
        enters: bool,
        reports: bool,
        boots: bool,
    }

    impl Default for Board {
        fn default() -> Self {
            Self {
                device: Device::default(),
                writes: Vec::new(),
                enters: true,
                reports: true,
                boots: true,
            }
        }
    }

    impl Control for Board {
        fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
            let address = u16::from_le_bytes([setup[2], setup[3]]);
            let count = self.device.control(setup, data)?;
            if setup[0] == 0xC0 && address == MCUFW_CTRL {
                if !self.enters {
                    data[0] &= !0x01;
                }
                if !self.reports {
                    data[0] &= !0x04;
                }
            }
            if setup[0] == 0x40 {
                self.writes.push((address, data.to_vec()));
                if address == MCUFW_CTRL && self.boots && data[0] & 0x02 != 0 {
                    let stored = self.device.registers.get(&MCUFW_CTRL).copied().unwrap_or(0);
                    self.device.registers.insert(MCUFW_CTRL, stored | 0xC0);
                }
            }
            Ok(count)
        }

        fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
            Ok(())
        }

        fn pause(&mut self, _: u32) {}
    }

    fn image(body: usize) -> Vec<u8> {
        let mut out = vec![0u8; HEADER_BYTES];
        out.extend((0..body).map(|index| (index * 7 % 251) as u8));
        out
    }

    fn pages_written(board: &Board) -> BTreeMap<(usize, usize), u8> {
        let mut page = 0usize;
        let mut bytes = BTreeMap::new();
        for (address, data) in &board.writes {
            if *address == MCUFW_CTRL && data.len() == 4 {
                let value = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                page = ((value >> 16) & 0b111) as usize;
            } else if *address >= FIRMWARE_START {
                let offset = usize::from(*address - FIRMWARE_START);
                for (index, byte) in data.iter().enumerate() {
                    bytes.insert((page, offset + index), *byte);
                }
            }
        }
        bytes
    }

    #[test]
    fn download_refuses_an_empty_body_before_touching_the_bus() {
        let mut board = Board::default();
        let refused = download(&mut Registers::new(&mut board), &[0u8; HEADER_BYTES]);
        assert_eq!(refused, Err(Error::Image));
        assert!(board.writes.is_empty());
    }

    #[test]
    fn download_writes_every_body_byte_to_its_page_offset() {
        let body = 2 * PAGE_BYTES + 100;
        let bytes = image(body);
        let mut board = Board::default();
        download(&mut Registers::new(&mut board), &bytes).expect("download");
        let written = pages_written(&board);
        for (index, expected) in bytes[HEADER_BYTES..].iter().enumerate() {
            let key = (index / PAGE_BYTES, index % PAGE_BYTES);
            assert_eq!(written.get(&key), Some(expected), "byte {index}");
        }
        assert_eq!(written.len(), body);
    }

    #[test]
    fn download_refuses_a_body_past_the_device_page_limit() {
        let mut board = Board::default();
        let refused = download(&mut Registers::new(&mut board), &image(8 * PAGE_BYTES + 1));
        assert_eq!(refused, Err(Error::Image));
        assert!(board.writes.is_empty());
    }

    #[test]
    fn download_fails_when_the_cpu_never_enters_download_mode() {
        let mut board = Board {
            enters: false,
            ..Board::default()
        };
        assert_eq!(
            download(&mut Registers::new(&mut board), &image(64)),
            Err(Error::Enable)
        );
    }

    #[test]
    fn download_fails_when_the_checksum_is_never_reported() {
        let mut board = Board {
            reports: false,
            ..Board::default()
        };
        assert_eq!(
            download(&mut Registers::new(&mut board), &image(64)),
            Err(Error::Checksum)
        );
    }

    #[test]
    fn download_fails_validation_when_the_firmware_does_not_boot() {
        let mut board = Board {
            boots: false,
            ..Board::default()
        };
        assert_eq!(
            download(&mut Registers::new(&mut board), &image(64)),
            Err(Error::Validate)
        );
    }

    #[test]
    fn header_version_refuses_a_truncated_header() {
        let header = [0u8; HEADER_BYTES];
        assert_eq!(header_version(&header[..8]), None);
    }
}
