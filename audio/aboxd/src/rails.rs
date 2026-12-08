//! Codec rails: the kernel windows onto the ACPM mailbox and SRAM, and the two S2MPS18 LDOs the
//! codec node names. The rail operations are in acpm.

use acpm::channel::{Channel, Error, Memory, Region};
use acpm::rail::Rail;
use acpm::regulator::{LDO33_CONTROL, LDO34_CONTROL};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

/// The ACPM IPC channel of the PMIC node, the `acpm-ipc-channel = <0x02>` that the vendor probe
/// resolves.
const CHANNEL: u32 = 2;

/// `vdd_pmic_codec_1p8`, LDO33: the codec AVDD, DBVDD1 and CPVDD1 supply.
pub const CODEC_1P8: Rail = Rail {
    name: "vdd_pmic_codec_1p8 LDO33",
    register: LDO33_CONTROL,
    minimum_uv: 700_000,
    target_uv: 1_800_000,
};

/// `vdd_codec_1p2`, LDO34: the codec CPVDD2 and DCVDD supply.
pub const CODEC_1P2: Rail = Rail {
    name: "vdd_codec_1p2 LDO34",
    register: LDO34_CONTROL,
    minimum_uv: 700_000,
    target_uv: 1_200_000,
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

pub type Codec<'a> = Channel<Windows<'a>>;

pub fn open(windows: Windows<'_>) -> Result<Codec<'_>, Error> {
    Channel::open(windows, CHANNEL)
}
