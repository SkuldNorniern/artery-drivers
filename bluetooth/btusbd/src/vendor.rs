use hci::Error as PacketError;
use hci::command::Opcode;
use hci::local::{COMPANY_BROADCOM, COMPANY_INTEL};

pub const INTEL_READ_VERSION: Opcode = Opcode::new(0x3F, 0x005);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Intel,
    Broadcom,
}

pub fn vendor_of(company: u16) -> Option<Vendor> {
    match company {
        COMPANY_INTEL => Some(Vendor::Intel),
        COMPANY_BROADCOM => Some(Vendor::Broadcom),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntelVersion {
    pub hw_platform: u8,
    pub hw_variant: u8,
    pub hw_revision: u8,
    pub fw_variant: u8,
    pub fw_revision: u8,
    pub fw_build_num: u8,
    pub fw_build_ww: u8,
    pub fw_build_yy: u8,
    pub fw_patch_num: u8,
}

impl IntelVersion {
    pub fn parse(params: &[u8]) -> Result<Self, PacketError> {
        match *params {
            [
                0,
                hw_platform,
                hw_variant,
                hw_revision,
                fw_variant,
                fw_revision,
                fw_build_num,
                fw_build_ww,
                fw_build_yy,
                fw_patch_num,
                ..,
            ] => Ok(Self {
                hw_platform,
                hw_variant,
                hw_revision,
                fw_variant,
                fw_revision,
                fw_build_num,
                fw_build_ww,
                fw_build_yy,
                fw_patch_num,
            }),
            [_, ..] => Err(PacketError::Length),
            [] => Err(PacketError::Truncated),
        }
    }
}
