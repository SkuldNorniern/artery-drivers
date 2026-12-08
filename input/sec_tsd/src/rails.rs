//! Brings up the two rails that power the touch controller through the ACPM mailbox. Each rail
//! is read, enabled at the voltage the stock device tree gives it when it is not already there,
//! and read back. The window handles come from the grants of the mailbox and the SRAM board
//! windows.

use acpm::channel::{Channel, Error, Memory, Region, RxSnapshot};
use acpm::regulator::{self, LDO35_CONTROL, LDO43_CONTROL, RailState};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

/// The ACPM type of the S2MPS18 PMIC block, which holds the LDO control registers. The vendor
/// `s2mps18_core.c` makes this block the I2C client at `I2C_ADDR_PMIC` (0x01), and the regulator
/// driver reads and writes through that client, so `i2c->addr` is 0x01.
const PMIC_TYPE: u8 = 0x01;
/// The ACPM IPC channel: the `acpm-ipc-channel = <0x02>` of the same node, which the vendor
/// `acpm_ipc_request_channel` resolves.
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

/// One request to the firmware: its outcome, and the two reply words the firmware wrote, which
/// are kept for the log whether or not the outcome is an error. `reply` is `None` when no reply
/// was taken for the request.
pub struct Exchange<T> {
    pub outcome: Result<T, Error>,
    pub reply: Option<[u32; 2]>,
    pub rx: Result<RxSnapshot, Error>,
}

pub fn state(channel: &mut Touch<'_>, rail: Rail) -> Exchange<RailState> {
    let outcome = channel
        .read(PMIC_TYPE, rail.register)
        .map(|control| regulator::decode(control, rail.minimum_uv));
    Exchange {
        outcome,
        reply: channel.last_reply(),
        rx: channel.rx_snapshot(),
    }
}

/// Sets the rail to its target voltage and enables it, or disables it and keeps the voltage.
pub fn set(channel: &mut Touch<'_>, rail: Rail, on: bool) -> Exchange<()> {
    let Some(control) = regulator::control(rail.target_uv, rail.minimum_uv, on) else {
        return Exchange {
            outcome: Err(Error::OutOfRange),
            reply: None,
            rx: channel.rx_snapshot(),
        };
    };
    let outcome = channel.write(PMIC_TYPE, rail.register, control);
    Exchange {
        outcome,
        reply: channel.last_reply(),
        rx: channel.rx_snapshot(),
    }
}

/// Whether the rail reads back enabled at its target voltage.
pub fn at_target(state: RailState, rail: Rail) -> bool {
    state.enabled && state.microvolts == rail.target_uv
}
