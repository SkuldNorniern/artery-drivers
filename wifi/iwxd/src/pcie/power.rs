use super::Error;
use super::device::Device;

const COMMAND: u16 = 0x04;
const COMMAND_MEMORY: u32 = 1 << 1;
const STATUS: u16 = 0x06;
const STATUS_CAPABILITIES: u32 = 1 << 4;
const CAPABILITY_POINTER: u16 = 0x34;
const CAPABILITY_WALK: u32 = 48;
const CAPABILITY_POWER_MANAGEMENT: u32 = 0x01;
const PMCSR: u16 = 4;
const POWER_STATE_MASK: u32 = 0b11;

fn capability(device: &mut impl Device, id: u32) -> Option<u16> {
    if device.config_read(STATUS, 2) & STATUS_CAPABILITIES == 0 {
        return None;
    }
    let mut pointer = (device.config_read(CAPABILITY_POINTER, 1) & 0xfc) as u16;
    for _ in 0..CAPABILITY_WALK {
        if pointer == 0 {
            break;
        }
        let header = device.config_read(pointer, 2);
        if header & 0xff == id {
            return Some(pointer);
        }
        pointer = ((header >> 8) & 0xfc) as u16;
    }
    None
}

pub fn check_d0(device: &mut impl Device) -> Result<(), Error> {
    let at = capability(device, CAPABILITY_POWER_MANAGEMENT).ok_or(Error::NoPowerManagement)?;
    let state = device.config_read(at + PMCSR, 2) & POWER_STATE_MASK;
    if state == 0 {
        Ok(())
    } else {
        Err(Error::NotD0(state))
    }
}

pub fn check_decode(device: &mut impl Device) -> Result<(), Error> {
    if device.config_read(COMMAND, 2) & COMMAND_MEMORY == 0 {
        return Err(Error::DecodeOff);
    }
    Ok(())
}
