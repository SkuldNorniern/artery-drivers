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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Chip, Event};
    use crate::rig::firmware_bytes;
    use rtlusb::bus::{BLOCK_BYTES, Registers};

    #[test]
    fn image_hands_over_the_payload_after_its_header() {
        let bytes = firmware_bytes(100);
        let image = Image::parse(&bytes).unwrap();
        assert_eq!(image.payload, &bytes[HEADER_BYTES..]);
    }

    #[test]
    fn image_with_another_signature_or_no_payload_is_refused() {
        let mut other = firmware_bytes(100);
        other[1] = 0x92;
        assert_eq!(Image::parse(&other), Err(Error::Signature));
        assert_eq!(Image::parse(&firmware_bytes(0)), Err(Error::Short));
        assert_eq!(Image::parse(&[0x88; 8]), Err(Error::Short));
    }

    #[test]
    fn download_writes_every_payload_byte_and_every_write_fits_the_transfer_limit() {
        let bytes = firmware_bytes(9000);
        let image = Image::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.expected_firmware = image.payload.to_vec();
        let mut registers = Registers::new(chip);
        download(&mut registers, &image).unwrap();
        let chip = &registers.bus;
        assert_eq!(&chip.window[..9000], image.payload);
        assert!(chip.events.iter().all(|event| match event {
            Event::Write { bytes, .. } => bytes.len() <= BLOCK_BYTES,
            _ => true,
        }));
    }

    #[test]
    fn unconfirmed_checksum_fails_the_download_with_the_checksum_error() {
        let bytes = firmware_bytes(300);
        let image = Image::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.expected_firmware = vec![0; 300];
        let mut registers = Registers::new(chip);
        assert_eq!(download(&mut registers, &image), Err(Error::Checksum));
    }

    #[test]
    fn image_that_never_reports_ready_is_reported_as_not_started() {
        let bytes = firmware_bytes(300);
        let image = Image::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.expected_firmware = image.payload.to_vec();
        chip.refuse_start = true;
        let mut registers = Registers::new(chip);
        assert_eq!(download(&mut registers, &image), Err(Error::NotStarted));
    }

    #[test]
    fn bus_failure_during_download_is_reported_as_a_bus_error() {
        let bytes = firmware_bytes(300);
        let image = Image::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.fail_reads = true;
        let mut registers = Registers::new(chip);
        assert_eq!(download(&mut registers, &image), Err(Error::Bus));
    }
}
