use super::{AGC, AGC_ENABLE_NOISE_FLOOR, AGC_NO_UPDATE_NOISE_FLOOR, AGC_NOISE_FLOOR};
use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const CCA: u32 = 0x9864;
const CCA_MIN_POWER: u32 = 0x1FF0_0000;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Device, Op};
    use crate::fixtures::{connected, settled_device};

    const AGC: u32 = 0x9860;

    #[test]
    fn noise_floor_load_restores_the_ceiling_after_writing_the_value() {
        let device = settled_device();
        let mut wmi = connected(&device);
        device.state().trace.clear();
        load(&mut wmi, NOMINAL).expect("load");
        let state = device.state();
        assert_eq!(state.trace.first(), Some(&Op::Rmw(0x9864, 0x114, 0x1FF)));
        assert_eq!(state.trace.last(), Some(&Op::Rmw(0x9864, 0x19C, 0x1FF)));
        assert_eq!(state.registers[&0x9864] & 0x1FF, 0x19C);
    }

    #[test]
    fn noise_floor_load_restarts_a_measurement_that_was_running() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(AGC, 0x8002 | 0x2_0000);
        device.state().clears.insert(AGC, (0x2, 1));
        device.state().trace.clear();
        load(&mut wmi, -110).expect("load");
        let state = device.state();
        assert!(state.trace.contains(&Op::Rmw(AGC, 0x8000, 0)));
        assert!(state.trace.contains(&Op::Rmw(AGC, 0x2_0000, 0)));
        assert_eq!(state.trace[state.trace.len() - 2], Op::Rmw(AGC, 2, 0));
    }

    #[test]
    fn noise_floor_reading_is_sign_extended_from_nine_bits_and_withheld_while_busy() {
        let reading = |nine_bits: u32, busy: bool| {
            let device = Device::new();
            let mut wmi = connected(&device);
            device.state().registers.insert(0x9864, nine_bits << 20);
            device
                .state()
                .registers
                .insert(AGC, if busy { 2 } else { 0 });
            read(&mut wmi).expect("read")
        };
        assert_eq!(reading(512 - 120, false), Some(-120));
        assert_eq!(reading(512 - 130, false), Some(-118));
        assert_eq!(reading(512 - 100, false), Some(-116));
        assert_eq!(reading(512 - 120, true), None);
    }

    #[test]
    fn noise_floor_start_updates_or_freezes_the_baseband_value() {
        let device = Device::new();
        let mut wmi = connected(&device);
        start(&mut wmi, true).expect("update");
        assert_eq!(device.state().registers[&AGC] & 0x2_8002, 0x8002);
        start(&mut wmi, false).expect("freeze");
        assert_eq!(device.state().registers[&AGC] & 0x2_8002, 0x2_8002);
    }
}
