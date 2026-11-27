use rtlusb::bus::Registers;
use usbgrant::bus::Control;
use usbgrant::descriptor::{
    self, BulkPipes, CONFIGURATION_BYTES_MAX, bulk_pipes, read_configuration,
};

pub const SYS_CFG: u16 = 0x00F0;
const CLASS_VENDOR: u8 = 0xFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Descriptor(descriptor::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    pub pipes: BulkPipes,
    pub sys_cfg: u32,
}

pub fn probe<B: Control>(registers: &mut Registers<B>) -> Result<Probe, Error> {
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(&mut registers.bus, &mut buffer).map_err(Error::Descriptor)?;
    let pipes = bulk_pipes(&buffer[..length], Some(CLASS_VENDOR)).map_err(Error::Descriptor)?;
    if pipes.inbound_count() == 0 || pipes.outbound_count() == 0 {
        return Err(Error::Descriptor(descriptor::Error::NoBulk));
    }
    let sys_cfg = registers.get(SYS_CFG, 4).map_err(|_| Error::Transfer)?;
    Ok(Probe { pipes, sys_cfg })
}
