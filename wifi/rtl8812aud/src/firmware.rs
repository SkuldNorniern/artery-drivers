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
