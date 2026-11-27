use super::{AGC, AGC_ENABLE_NOISE_FLOOR, AGC_NO_UPDATE_NOISE_FLOOR, AGC_NOISE_FLOOR};
use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const CCA: u32 = 0x9864;
const CCA_MIN_POWER: u32 = 0x0FF8_0000;
const FIELD: u32 = 0x1FF;
const NOMINAL_DBM: i16 = -118;
const MINIMUM_DBM: i16 = -127;
const MAXIMUM_DBM: i16 = -116;
const RESTORE_DBM: i16 = -50;
const LOAD_TIMEOUT_US: u32 = 22_200;

pub const NOMINAL: i16 = NOMINAL_DBM;

fn encode(dbm: i16) -> u32 {
    ((dbm as i32 as u32) << 1) & FIELD
}

pub fn start<T: Transport>(wmi: &mut Wmi<T>, update: bool) -> Result<(), Error> {
    wmi.set(AGC, AGC_ENABLE_NOISE_FLOOR)?;
    if update {
        wmi.clear(AGC, AGC_NO_UPDATE_NOISE_FLOOR)?;
    } else {
        wmi.set(AGC, AGC_NO_UPDATE_NOISE_FLOOR)?;
    }
    wmi.set(AGC, AGC_NOISE_FLOOR)
}

pub fn load<T: Transport>(wmi: &mut Wmi<T>, dbm: i16) -> Result<(), Error> {
    let control = wmi.read(AGC)?;
    wmi.read_modify_write(CCA, encode(dbm), FIELD)?;
    if control & AGC_NOISE_FLOOR != 0 {
        wmi.clear(AGC, AGC_NOISE_FLOOR)?;
    }
    wmi.clear(AGC, AGC_ENABLE_NOISE_FLOOR)?;
    wmi.clear(AGC, AGC_NO_UPDATE_NOISE_FLOOR)?;
    wmi.set(AGC, AGC_NOISE_FLOOR)?;
    wmi.wait(AGC, AGC_NOISE_FLOOR, 0, LOAD_TIMEOUT_US)?;
    if control & AGC_NOISE_FLOOR != 0 {
        if control & AGC_ENABLE_NOISE_FLOOR != 0 {
            wmi.set(AGC, AGC_ENABLE_NOISE_FLOOR)?;
        }
        if control & AGC_NO_UPDATE_NOISE_FLOOR != 0 {
            wmi.set(AGC, AGC_NO_UPDATE_NOISE_FLOOR)?;
        }
        wmi.set(AGC, AGC_NOISE_FLOOR)?;
    }
    wmi.read_modify_write(CCA, encode(RESTORE_DBM), FIELD)
}

pub fn read<T: Transport>(wmi: &mut Wmi<T>) -> Result<Option<i16>, Error> {
    if wmi.read(AGC)? & AGC_NOISE_FLOOR != 0 {
        return Ok(None);
    }
    let raw = (wmi.read(CCA)? & CCA_MIN_POWER) >> CCA_MIN_POWER.trailing_zeros();
    let signed = ((raw << 23) as i32 >> 23) as i16;
    Ok(Some(if signed > MAXIMUM_DBM {
        MAXIMUM_DBM
    } else if signed < MINIMUM_DBM {
        NOMINAL_DBM
    } else {
        signed
    }))
}
