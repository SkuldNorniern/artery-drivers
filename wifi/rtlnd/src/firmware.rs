use crate::regs::{
    MCUFWDL, MCUFWDL_CHECKSUM, MCUFWDL_ENABLE, MCUFWDL_INIT_READY, MCUFWDL_PAGE, MCUFWDL_PAGE_MASK,
    MCUFWDL_READY, MCUFWDL_ROM_DOWNLOAD, SYS_FUNC_EN_CPU, SYS_FUNC_EN_HIGH,
};
use rtlusb::bus::{BLOCK_BYTES, Registers};
use usbgrant::bus::Control;

pub const CHIP: &[u8] = b"rtl8188eu";
pub const VERSION: &[u8] = b"1";
pub const ROLE_FIRMWARE: &[u8] = b"fw";
pub const ROLE_TABLES: &[u8] = b"tables";
pub const HEADER_BYTES: usize = 32;
const SIGNATURE_MASK: u16 = 0xFFF0;
const SIGNATURE: u16 = 0x88E0;
const PAGE_BYTES: usize = 4096;
const WINDOW: u16 = 0x1000;
const CHECKSUM_TRIES: u32 = 50;
const START_TRIES: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Short,
    Signature,
    Bus,
    Checksum,
    NotStarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image<'a> {
    pub version: u16,
    pub subversion: u8,
    pub payload: &'a [u8],
}

impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let (head, payload) = bytes.split_at_checked(HEADER_BYTES).ok_or(Error::Short)?;
        if u16::from_le_bytes([head[0], head[1]]) & SIGNATURE_MASK != SIGNATURE {
            return Err(Error::Signature);
        }
        if payload.is_empty() {
            return Err(Error::Short);
        }
        Ok(Self {
            version: u16::from_le_bytes([head[4], head[5]]),
            subversion: head[6],
            payload,
        })
    }
}

fn reset_processor<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    let high = |registers: &mut Registers<B>, clear, set| {
        registers
            .update(SYS_FUNC_EN_HIGH, 1, u32::from(clear), u32::from(set))
            .map_err(|_| Error::Bus)
    };
    high(registers, SYS_FUNC_EN_CPU, 0)?;
    high(registers, 0, SYS_FUNC_EN_CPU)
}

pub fn download<B: Control>(registers: &mut Registers<B>, image: &Image<'_>) -> Result<(), Error> {
    let bus = |_| Error::Bus;
    reset_processor(registers)?;
    registers
        .update(MCUFWDL, 1, 0, u32::from(MCUFWDL_ENABLE))
        .map_err(bus)?;
    registers
        .update(MCUFWDL_PAGE, 1, u32::from(MCUFWDL_ROM_DOWNLOAD), 0)
        .map_err(bus)?;
    registers
        .update(MCUFWDL, 1, u32::from(MCUFWDL_CHECKSUM), 0)
        .map_err(bus)?;
    for (page, chunk) in image.payload.chunks(PAGE_BYTES).enumerate() {
        registers
            .update(
                MCUFWDL_PAGE,
                1,
                u32::from(MCUFWDL_PAGE_MASK),
                (page as u32) & u32::from(MCUFWDL_PAGE_MASK),
            )
            .map_err(bus)?;
        for (index, block) in chunk.chunks(BLOCK_BYTES).enumerate() {
            registers
                .write(WINDOW + (index * BLOCK_BYTES) as u16, block)
                .map_err(bus)?;
        }
    }
    registers
        .update(MCUFWDL, 1, u32::from(MCUFWDL_ENABLE), 0)
        .map_err(bus)?;
    let mask = u32::from(MCUFWDL_CHECKSUM);
    if !registers
        .poll(MCUFWDL, 1, (mask, mask), CHECKSUM_TRIES)
        .map_err(bus)?
    {
        return Err(Error::Checksum);
    }
    registers
        .update(
            MCUFWDL,
            1,
            u32::from(MCUFWDL_INIT_READY),
            u32::from(MCUFWDL_READY),
        )
        .map_err(bus)?;
    reset_processor(registers)?;
    let mask = u32::from(MCUFWDL_INIT_READY);
    if !registers
        .poll(MCUFWDL, 1, (mask, mask), START_TRIES)
        .map_err(bus)?
    {
        return Err(Error::NotStarted);
    }
    Ok(())
}
