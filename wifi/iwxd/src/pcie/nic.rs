use super::Error;
use super::device::{Device, clear_bits, poll, set_bits};
use super::regs::{
    DBG_HPET_MEM, DBG_HPET_MEM_VALUE, DBG_LINK_PWR_MGMT, GIO_CHICKEN, GIO_L1A_NO_L0S_RX, GIO_REG,
    GIO_REG_L0S_DISABLED, GP_CNTRL, GP_GOING_TO_SLEEP, GP_INIT_DONE, GP_MAC_ACCESS_REQ,
    GP_MAC_CLOCK_READY, HW_IF_CONFIG, HW_IF_HAP_WAKE_L1A, HW_IF_NIC_READY, HW_IF_PREPARE, HW_REV,
    HW_REV_TYPE_MASK, HW_RF_ID, HW_RFID_TYPE_MASK, LINK_PWR_MGMT_DISABLED, MBOX_OS_ALIVE, MBOX_SET,
    PCI_COMMAND, PCI_COMMAND_MASTER, PRPH_DWORD_ACCESS, PRPH_RADDR, PRPH_RDAT, PRPH_WADDR,
    PRPH_WDAT, RESET, RESET_MASTER_DISABLED, RESET_STOP_MASTER, RESET_SW, UMAC_PRPH_OFFSET,
};

const READY_US: u32 = 50;
const PREPARE_ROUNDS: u32 = 10;
const PREPARE_WINDOW_US: u32 = 150_000;
const PREPARE_STEP_US: u32 = 500;
const CLOCK_US: u32 = 25_000;
const ACCESS_US: u32 = 15_000;
const MASTER_US: u32 = 100;
const RESET_SETTLE_US: u32 = 5_000;
const LINK_SETTLE_US: u32 = 1_000;
const ROUND_SETTLE_US: u32 = 25_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub hw_rev: u32,
    pub rf_id: u32,
}

impl Identity {
    pub const fn mac_type(&self) -> u16 {
        ((self.hw_rev & HW_REV_TYPE_MASK) >> 4) as u16
    }

    pub const fn rf_type(&self) -> u16 {
        ((self.rf_id & HW_RFID_TYPE_MASK) >> 12) as u16
    }
}

pub fn identify(device: &mut impl Device, hw_type: u32) -> Result<Identity, Error> {
    let hw_rev = device.read32(HW_REV);
    if hw_rev == u32::MAX {
        return Err(Error::NoDevice);
    }
    if hw_rev & HW_REV_TYPE_MASK != hw_type {
        return Err(Error::WrongDevice(hw_rev));
    }
    let rf_id = device.read32(HW_RF_ID);
    Ok(Identity { hw_rev, rf_id })
}

pub fn disable_bus_master(device: &mut impl Device) -> Result<(), Error> {
    let command = device.config_read(PCI_COMMAND, 2);
    device.config_write(PCI_COMMAND, 2, command & !PCI_COMMAND_MASTER);
    if device.config_read(PCI_COMMAND, 2) & PCI_COMMAND_MASTER != 0 {
        return Err(Error::BusMaster);
    }
    Ok(())
}

pub fn enable_bus_master(device: &mut impl Device) -> Result<(), Error> {
    let command = device.config_read(PCI_COMMAND, 2);
    device.config_write(PCI_COMMAND, 2, command | PCI_COMMAND_MASTER);
    if device.config_read(PCI_COMMAND, 2) & PCI_COMMAND_MASTER == 0 {
        return Err(Error::BusMaster);
    }
    Ok(())
}

fn hardware_ready(device: &mut impl Device) -> Result<bool, Error> {
    set_bits(device, HW_IF_CONFIG, HW_IF_NIC_READY);
    let ready = poll(
        device,
        HW_IF_CONFIG,
        HW_IF_NIC_READY,
        HW_IF_NIC_READY,
        READY_US,
    )?;
    if ready {
        set_bits(device, MBOX_SET, MBOX_OS_ALIVE);
    }
    Ok(ready)
}

pub fn take_ownership(device: &mut impl Device) -> Result<(), Error> {
    if hardware_ready(device)? {
        return Ok(());
    }
    set_bits(device, DBG_LINK_PWR_MGMT, LINK_PWR_MGMT_DISABLED);
    device.delay_us(LINK_SETTLE_US)?;
    for _ in 0..PREPARE_ROUNDS {
        set_bits(device, HW_IF_CONFIG, HW_IF_PREPARE);
        let mut waited = 0;
        while waited < PREPARE_WINDOW_US {
            if hardware_ready(device)? {
                return Ok(());
            }
            device.delay_us(PREPARE_STEP_US)?;
            waited += PREPARE_STEP_US;
        }
        device.delay_us(ROUND_SETTLE_US)?;
    }
    Err(Error::NotReady)
}

pub fn stop_master(device: &mut impl Device) -> Result<bool, Error> {
    set_bits(device, RESET, RESET_STOP_MASTER);
    poll(
        device,
        RESET,
        RESET_MASTER_DISABLED,
        RESET_MASTER_DISABLED,
        MASTER_US,
    )
}

pub fn software_reset(device: &mut impl Device) -> Result<(), Error> {
    set_bits(device, RESET, RESET_SW);
    device.delay_us(RESET_SETTLE_US)
}

pub fn power_up(device: &mut impl Device) -> Result<(), Error> {
    set_bits(device, GIO_REG, GIO_REG_L0S_DISABLED);
    set_bits(device, GIO_CHICKEN, GIO_L1A_NO_L0S_RX);
    set_bits(device, DBG_HPET_MEM, DBG_HPET_MEM_VALUE);
    set_bits(device, HW_IF_CONFIG, HW_IF_HAP_WAKE_L1A);
    set_bits(device, GP_CNTRL, GP_INIT_DONE);
    if poll(
        device,
        GP_CNTRL,
        GP_MAC_CLOCK_READY,
        GP_MAC_CLOCK_READY,
        CLOCK_US,
    )? {
        Ok(())
    } else {
        Err(Error::ClockStuck)
    }
}

pub fn power_down(device: &mut impl Device) -> Result<(), Error> {
    stop_master(device)?;
    software_reset(device)?;
    clear_bits(device, GP_CNTRL, GP_INIT_DONE);
    Ok(())
}

fn grab_access(device: &mut impl Device) -> Result<(), Error> {
    set_bits(device, GP_CNTRL, GP_MAC_ACCESS_REQ);
    let ready = poll(
        device,
        GP_CNTRL,
        GP_MAC_CLOCK_READY | GP_GOING_TO_SLEEP,
        GP_MAC_CLOCK_READY,
        ACCESS_US,
    )?;
    if !ready {
        clear_bits(device, GP_CNTRL, GP_MAC_ACCESS_REQ);
        return Err(Error::ClockStuck);
    }
    Ok(())
}

pub fn prph_write(device: &mut impl Device, address: u32, value: u32) -> Result<(), Error> {
    grab_access(device)?;
    device.write32(PRPH_WADDR, address | PRPH_DWORD_ACCESS);
    device.write32(PRPH_WDAT, value);
    clear_bits(device, GP_CNTRL, GP_MAC_ACCESS_REQ);
    Ok(())
}

pub fn prph_read(device: &mut impl Device, address: u32) -> Result<u32, Error> {
    grab_access(device)?;
    device.write32(PRPH_RADDR, address | PRPH_DWORD_ACCESS);
    let value = device.read32(PRPH_RDAT);
    clear_bits(device, GP_CNTRL, GP_MAC_ACCESS_REQ);
    Ok(value)
}

pub fn umac_prph_write(device: &mut impl Device, address: u32, value: u32) -> Result<(), Error> {
    prph_write(device, address + UMAC_PRPH_OFFSET, value)
}

pub fn umac_prph_read(device: &mut impl Device, address: u32) -> Result<u32, Error> {
    prph_read(device, address + UMAC_PRPH_OFFSET)
}

pub fn locked_read(device: &mut impl Device, offset: u32) -> Result<u32, Error> {
    grab_access(device)?;
    let value = device.read32(offset);
    clear_bits(device, GP_CNTRL, GP_MAC_ACCESS_REQ);
    Ok(value)
}
