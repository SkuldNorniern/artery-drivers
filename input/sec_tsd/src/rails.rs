//! Touch controller rails: the kernel windows onto the ACPM mailbox and SRAM, and the two rails the
//! touch node names. The rail operations themselves are in acpm.

use acpm::channel::{Channel, Error, Memory, Region};
use acpm::rail::Rail;
use acpm::regulator::{LDO35_CONTROL, LDO43_CONTROL};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

/// The ACPM IPC channel: the `acpm-ipc-channel = <0x02>` of the same node, which the vendor
/// `acpm_ipc_request_channel` resolves.
const CHANNEL: u32 = 2;

/// `tsp_io`, LDO35. The stock tree gives it the 0.7 V range minimum and a 1.8 V target.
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
