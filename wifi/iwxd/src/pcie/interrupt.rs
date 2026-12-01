use super::Error;
use super::device::{Device, clear_bits};
use super::nic::{umac_prph_read, umac_prph_write};
use super::regs::{
    FH_INT_STATUS, INT, INT_ALIVE, INT_FH_RX, INT_HW_ERR, INT_MASK, INT_SW_ERR, MSIX_FH_ERROR,
    MSIX_FH_INT_CAUSES, MSIX_FH_INT_MASK, MSIX_FH_RX_QUEUE0, MSIX_HW_ALIVE, MSIX_HW_HW_ERR,
    MSIX_HW_INT_CAUSES, MSIX_HW_INT_MASK, MSIX_HW_SW_ERR, MSIX_IVAR, MSIX_NON_AUTO_CLEAR,
    MSIX_RX_IVAR, PCI_CAPABILITY_MSI, PCI_CAPABILITY_MSIX, PCI_CAPABILITY_POINTER, PCI_STATUS,
    PCI_STATUS_CAPABILITIES, UREG_CHICK, UREG_CHICK_MSI_ENABLE, UREG_CHICK_MSIX_ENABLE,
};

const CAPABILITY_WALK: u32 = 48;
const MSI_ENABLE: u32 = 1 << 0;
const MSIX_ENABLE: u32 = 1 << 15;
const FH_CAUSE_BITS: [u32; 4] = [16, 17, 19, 21];
const HW_CAUSE_BITS: [u32; 12] = [0, 1, 2, 3, 6, 7, 8, 25, 26, 27, 29, 30];
const FH_IVAR_BASE: i32 = -16;
const HW_IVAR_BASE: i32 = 16;
const MSI_LOAD_MASK: u32 = INT_ALIVE | INT_FH_RX;
const MSI_RUN_MASK: u32 = INT_ALIVE | INT_FH_RX | INT_HW_ERR | INT_SW_ERR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Msi,
    MsiX,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupts {
    pub mode: Mode,
    fh_init_mask: u32,
    hw_init_mask: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Causes {
    pub receive: bool,
    pub alive: bool,
    pub error: bool,
}

pub fn detect(device: &mut impl Device) -> Result<Mode, Error> {
    if device.config_read(PCI_STATUS, 2) & PCI_STATUS_CAPABILITIES == 0 {
        return Err(Error::NoInterrupt);
    }
    let mut pointer = device.config_read(PCI_CAPABILITY_POINTER, 1) & 0xfc;
    let mut found = None;
    for _ in 0..CAPABILITY_WALK {
        if pointer == 0 {
            break;
        }
        let header = device.config_read(pointer as u16, 2);
        let control = device.config_read(pointer as u16 + 2, 2);
        match header & 0xff {
            id if id == PCI_CAPABILITY_MSIX && control & MSIX_ENABLE != 0 => {
                return Ok(Mode::MsiX);
            }
            id if id == PCI_CAPABILITY_MSI && control & MSI_ENABLE != 0 => found = Some(Mode::Msi),
            _ => {}
        }
        pointer = (header >> 8) & 0xfc;
    }
    found.ok_or(Error::NoInterrupt)
}

fn ivar(base: i32, bit: u32) -> u32 {
    MSIX_IVAR.wrapping_add_signed(bit as i32 + base)
}

fn route_msix(device: &mut impl Device) {
    for bit in FH_CAUSE_BITS {
        device.write8(ivar(FH_IVAR_BASE, bit), MSIX_NON_AUTO_CLEAR);
        clear_bits(device, MSIX_FH_INT_MASK, 1 << bit);
    }
    for bit in HW_CAUSE_BITS {
        device.write8(ivar(HW_IVAR_BASE, bit), MSIX_NON_AUTO_CLEAR);
        clear_bits(device, MSIX_HW_INT_MASK, 1 << bit);
    }
    device.write8(MSIX_RX_IVAR, MSIX_NON_AUTO_CLEAR);
    clear_bits(device, MSIX_FH_INT_MASK, MSIX_FH_RX_QUEUE0);
}

pub fn configure(device: &mut impl Device, mode: Mode) -> Result<Interrupts, Error> {
    let select = match mode {
        Mode::Msi => UREG_CHICK_MSI_ENABLE,
        Mode::MsiX => UREG_CHICK_MSIX_ENABLE,
    };
    let chick = umac_prph_read(device, UREG_CHICK)?;
    umac_prph_write(device, UREG_CHICK, chick | select)?;
    if mode == Mode::Msi {
        return Ok(Interrupts {
            mode,
            fh_init_mask: 0,
            hw_init_mask: 0,
        });
    }
    route_msix(device);
    Ok(Interrupts {
        mode,
        fh_init_mask: !device.read32(MSIX_FH_INT_MASK),
        hw_init_mask: !device.read32(MSIX_HW_INT_MASK),
    })
}

pub fn mask_all(device: &mut impl Device) {
    device.write32(INT_MASK, 0);
    device.write32(MSIX_FH_INT_MASK, u32::MAX);
    device.write32(MSIX_HW_INT_MASK, u32::MAX);
}

impl Interrupts {
    pub fn enable_load(&self, device: &mut impl Device) {
        match self.mode {
            Mode::Msi => device.write32(INT_MASK, MSI_LOAD_MASK),
            Mode::MsiX => {
                device.write32(MSIX_HW_INT_MASK, !MSIX_HW_ALIVE);
                device.write32(MSIX_FH_INT_MASK, !self.fh_init_mask);
            }
        }
    }

    pub fn enable_all(&self, device: &mut impl Device) {
        match self.mode {
            Mode::Msi => device.write32(INT_MASK, MSI_RUN_MASK),
            Mode::MsiX => {
                device.write32(MSIX_HW_INT_MASK, !self.hw_init_mask);
                device.write32(MSIX_FH_INT_MASK, !self.fh_init_mask);
            }
        }
    }

    pub fn disable(&self, device: &mut impl Device) {
        match self.mode {
            Mode::Msi => device.write32(INT_MASK, 0),
            Mode::MsiX => {
                device.write32(MSIX_HW_INT_MASK, u32::MAX);
                device.write32(MSIX_FH_INT_MASK, u32::MAX);
            }
        }
    }

    pub fn take(&self, device: &mut impl Device) -> Causes {
        let causes = match self.mode {
            Mode::Msi => {
                let pending = device.read32(INT);
                device.write32(INT, pending);
                let fh = device.read32(FH_INT_STATUS);
                device.write32(FH_INT_STATUS, fh);
                Causes {
                    receive: pending & INT_FH_RX != 0,
                    alive: pending & INT_ALIVE != 0,
                    error: pending & (INT_HW_ERR | INT_SW_ERR) != 0,
                }
            }
            Mode::MsiX => {
                let fh = device.read32(MSIX_FH_INT_CAUSES);
                device.write32(MSIX_FH_INT_CAUSES, fh);
                let hw = device.read32(MSIX_HW_INT_CAUSES);
                device.write32(MSIX_HW_INT_CAUSES, hw);
                Causes {
                    receive: fh & MSIX_FH_RX_QUEUE0 != 0,
                    alive: hw & MSIX_HW_ALIVE != 0,
                    error: hw & (MSIX_HW_SW_ERR | MSIX_HW_HW_ERR) != 0 || fh & MSIX_FH_ERROR != 0,
                }
            }
        };
        device.acknowledge_interrupt();
        causes
    }
}
