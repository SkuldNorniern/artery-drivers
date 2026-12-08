//! Reads and sets the S2MPS18 LDOs that power a driver's chips, through an ACPM channel. A rail is
//! its control register, the regulator minimum of its range and the voltage it is set to.

use crate::channel::{Channel, Error, Memory};
use crate::regulator::{self, RailState};

/// The ACPM type of the S2MPS18 PMIC block, which holds the LDO control registers. The vendor
/// `s2mps18_core.c` makes this block the I2C client at `I2C_ADDR_PMIC` (0x01), and the regulator
/// driver reads and writes through that client, so `i2c->addr` is 0x01.
pub const PMIC_TYPE: u8 = 0x01;

#[derive(Clone, Copy)]
pub struct Rail {
    pub name: &'static str,
    pub register: u8,
    pub minimum_uv: u32,
    pub target_uv: u32,
}

pub fn state<M: Memory>(channel: &mut Channel<M>, rail: Rail) -> Result<RailState, Error> {
    channel
        .read(PMIC_TYPE, rail.register)
        .map(|control| regulator::decode(control, rail.minimum_uv))
}

/// Sets the rail to its target voltage and enables it, or disables it and keeps the voltage.
pub fn set<M: Memory>(channel: &mut Channel<M>, rail: Rail, on: bool) -> Result<(), Error> {
    let control =
        regulator::control(rail.target_uv, rail.minimum_uv, on).ok_or(Error::OutOfRange)?;
    channel.write(PMIC_TYPE, rail.register, control)
}

/// Whether the rail reads back enabled at its target voltage.
pub fn at_target(state: RailState, rail: Rail) -> bool {
    state.enabled && state.microvolts == rail.target_uv
}
