use crate::phy::{Context, Entry, for_each_active};
use crate::tables::{AGC, BB, RF_A, RF_B};
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

const SYS_FUNC_EN: u16 = 0x0002;
const FEN_USBA: u8 = 1 << 2;
const FEN_BB_GLB_RST: u8 = 1 << 1;
const FEN_BB_RSTB: u8 = 1 << 0;
const RF_CTRL: u16 = 0x001F;
const RF_B_CTRL: u16 = 0x0076;
const RF_ENABLE: u8 = (1 << 0) | (1 << 1) | (1 << 2);
const AFE_CTRL3: u16 = 0x002C;
const AFE_CRYSTAL_MASK: u32 = 0x7FF8_0000;
const AFE_CRYSTAL_SHIFT: u32 = 19;
const LSSI_WRITE: [u16; 2] = [0x0C90, 0x0E90];
const RF_ADDRESS_SHIFT: u32 = 20;
const RF_DATA_MASK: u32 = 0x000F_FFFF;
const RF_WORD_MASK: u32 = 0x0FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

fn set8<B: Control>(registers: &mut Registers<B>, address: u16, bits: u8) -> Result<(), Fault> {
    let mut value = [0u8; 1];
    registers.read(address, &mut value)?;
    registers.write(address, &[value[0] | bits])
}

fn write_rf<B: Control>(
    registers: &mut Registers<B>,
    path: usize,
    address: u16,
    data: u32,
) -> Result<(), Fault> {
    let word = ((u32::from(address) << RF_ADDRESS_SHIFT) | (data & RF_DATA_MASK)) & RF_WORD_MASK;
    registers.put(LSSI_WRITE[path], 4, word)
}

fn apply_entry<B: Control>(
    device: &mut Registers<B>,
    entry: &Entry,
    path: usize,
) -> Result<(), Error> {
    match *entry {
        Entry::Write8(address, value) => device.write(address, &[value])?,
        Entry::Write(address, value) => device.put(address, 4, value)?,
        Entry::Rf(address, value) => write_rf(device, path, address, value)?,
        Entry::Sleep(micros) => device.bus.pause(micros.div_ceil(1000).max(1) * 1000),
        Entry::If(_) | Entry::Elif(_) | Entry::Else | Entry::Endif | Entry::Check => {}
    }
    Ok(())
}

pub fn apply<B: Control>(
    device: &mut Registers<B>,
    table: &[Entry],
    context: &Context,
    path: usize,
) -> Result<(), Error> {
    for_each_active(table, context, |entry| apply_entry(device, entry, path))
}

pub fn bring_up<B: Control>(
    device: &mut Registers<B>,
    context: &Context,
    paths: usize,
    crystal_cap: u8,
) -> Result<(), Error> {
    set8(device, SYS_FUNC_EN, FEN_USBA)?;
    set8(device, SYS_FUNC_EN, FEN_BB_RSTB | FEN_BB_GLB_RST)?;
    device.write(RF_CTRL, &[RF_ENABLE])?;
    device.write(RF_B_CTRL, &[RF_ENABLE])?;
    apply(device, BB, context, 0)?;
    apply(device, AGC, context, 0)?;
    let cap = u32::from(crystal_cap & 0x3F);
    let crystal = device.get(AFE_CTRL3, 4)?;
    let crystal = (crystal & !AFE_CRYSTAL_MASK)
        | (((cap | (cap << 6)) << AFE_CRYSTAL_SHIFT) & AFE_CRYSTAL_MASK);
    device.put(AFE_CTRL3, 4, crystal)?;
    for (path, table) in [RF_A, RF_B].iter().take(paths).enumerate() {
        apply(device, table, context, path)?;
    }
    Ok(())
}
