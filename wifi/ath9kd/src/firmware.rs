use crate::error::Error;
use crate::transport::Transport;

const REQUEST_DOWNLOAD: u8 = 0x30;
const REQUEST_DOWNLOAD_COMPLETE: u8 = 0x31;
const LOAD_ADDRESS: u32 = 0x501000;
const TEXT_ADDRESS: u32 = 0x903000;
const MAX_IMAGE: usize = (TEXT_ADDRESS - LOAD_ADDRESS) as usize;
const BLOCK: usize = 512;

pub fn check(image: &[u8]) -> Result<(), Error> {
    if image.is_empty() {
        return Err(Error::EmptyFirmware);
    }
    if image.len() > MAX_IMAGE {
        return Err(Error::FirmwareTooLarge);
    }
    Ok(())
}

pub fn download<T: Transport>(transport: &mut T, image: &[u8]) -> Result<(), Error> {
    check(image)?;
    let mut address = LOAD_ADDRESS;
    for block in image.chunks(BLOCK) {
        transport
            .control_out(REQUEST_DOWNLOAD, (address >> 8) as u16, block)
            .map_err(Error::Transport)?;
        address += block.len() as u32;
    }
    transport
        .control_out(REQUEST_DOWNLOAD_COMPLETE, (TEXT_ADDRESS >> 8) as u16, &[])
        .map_err(Error::Transport)
}
