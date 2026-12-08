//! Reads the two rails that power the touch controller through the ACPM mailbox. Read only:
//! the rails are reported, never enabled or retuned. The window handles come from the grants of
//! the mailbox and the SRAM board windows.

use acpm::channel::{Channel, Error, Memory, Region};
use acpm::regulator::{self, LDO35_CONTROL, LDO43_CONTROL, RailState};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

/// The S2MPS18 PMIC, as the ACPM firmware addresses it (`TYPE_S2MPS18` of the vendor driver).
const PMIC_TYPE: u8 = 0;
/// The IPC channel of the S2MPS18, the `acpm-ipc-channel` of its device-tree node.
const CHANNEL: u32 = 2;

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

/// State of the touch I/O rail (LDO35) and the touch analog rail (LDO43).
pub fn read_touch_rails(windows: Windows<'_>) -> Result<(RailState, RailState), Error> {
    let mut channel = Channel::open(windows, CHANNEL)?;
    let io = channel.read(PMIC_TYPE, LDO35_CONTROL)?;
    let analog = channel.read(PMIC_TYPE, LDO43_CONTROL)?;
    Ok((regulator::decode_ldo35(io), regulator::decode_ldo43(analog)))
}
