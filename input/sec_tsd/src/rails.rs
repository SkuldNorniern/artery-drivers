//! Brings up the two rails that power the touch controller through the ACPM mailbox. Each rail
//! is read, enabled at the voltage the stock device tree gives it when it is not already there,
//! and read back. The window handles come from the grants of the mailbox and the SRAM board
//! windows.

use acpm::channel::{Channel, Error, Memory, Region};
use acpm::regulator::{self, LDO35_CONTROL, LDO43_CONTROL, RailState};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

/// The S2MPS18 PMIC, as the ACPM firmware addresses it (`TYPE_S2MPS18` of the vendor driver).
const PMIC_TYPE: u8 = 0;
/// The IPC channel of the S2MPS18, the `acpm-ipc-channel` of its device-tree node.
const CHANNEL: u32 = 2;

/// A touch rail as the stock device tree describes it: its control register, the regulator
/// minimum of its range, and the voltage its `regulator-min/max-microvolt` pins it to.
#[derive(Clone, Copy)]
pub struct Rail {
    pub name: &'static str,
    pub register: u8,
    pub minimum_uv: u32,
    pub target_uv: u32,
}

/// `tsp_io`, LDO35.
pub const IO: Rail = Rail {
    name: "tsp_io LDO35",
    register: LDO35_CONTROL,
    minimum_uv: 700_000,
    target_uv: 1_800_000,
};

/// `tsp_avdd`, LDO43.
pub const ANALOG: Rail = Rail {
    name: "tsp_avdd LDO43",
    register: LDO43_CONTROL,
    minimum_uv: 1_800_000,
    target_uv: 3_000_000,
};

pub struct Windows<'a> {
    pub kernel: &'a mut Kernel,
    pub mailbox: &'a CapabilityHandle,
    pub sram: &'a CapabilityHandle,
}

impl Memory for Windows<'_> {
    fn get(&mut self, region: Region, offset: u64) -> Option<u32> {
        let window = match region {
            Region::Sram => self.sram,
            Region::Mailbox => self.mailbox,
        };
        let reply = self.kernel.region_read(window, offset, 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn put(&mut self, region: Region, offset: u64, value: u32) -> bool {
        let window = match region {
            Region::Sram => self.sram,
            Region::Mailbox => self.mailbox,
        };
        self.kernel
            .region_write(window, offset, 4, u64::from(value))
            .status
            == 0
    }
}

pub type Touch<'a> = Channel<Windows<'a>>;

pub fn open(windows: Windows<'_>) -> Result<Touch<'_>, Error> {
    Channel::open(windows, CHANNEL)
}

pub fn state(channel: &mut Touch<'_>, rail: Rail) -> Result<RailState, Error> {
    let control = channel.read(PMIC_TYPE, rail.register)?;
    Ok(regulator::decode(control, rail.minimum_uv))
}

/// Sets the rail to its target voltage and enables it, or disables it and keeps the voltage.
pub fn set(channel: &mut Touch<'_>, rail: Rail, on: bool) -> Result<(), Error> {
    let control =
        regulator::control(rail.target_uv, rail.minimum_uv, on).ok_or(Error::OutOfRange)?;
    channel.write(PMIC_TYPE, rail.register, control)
}

/// Whether the rail reads back enabled at its target voltage.
pub fn at_target(state: RailState, rail: Rail) -> bool {
    state.enabled && state.microvolts == rail.target_uv
}
