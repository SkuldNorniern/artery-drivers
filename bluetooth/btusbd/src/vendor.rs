use hci::Error as PacketError;
use hci::command::Opcode;
use hci::local::{COMPANY_BROADCOM, COMPANY_INTEL};

pub const INTEL_READ_VERSION: Opcode = Opcode::new(0x3F, 0x005);
pub const INTEL_RESET: Opcode = Opcode::new(0x3F, 0x001);
pub const INTEL_SECURE_SEND: Opcode = Opcode::new(0x3F, 0x009);
pub const INTEL_ENTER_MANUFACTURER: Opcode = Opcode::new(0x3F, 0x011);
pub const INTEL_WRITE_DDC: Opcode = Opcode::new(0x3F, 0x08B);

pub const INTEL_VENDOR_EVENT: u8 = 0xFF;
pub const INTEL_BOOTUP_SUBEVENT: u8 = 0x02;
pub const INTEL_TLV_REQUEST: u8 = 0xFF;
pub const TLV_CNVI_TOP: u8 = 0x10;
pub const TLV_CNVR_TOP: u8 = 0x11;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlvVersion {
    pub cnvi_top: u32,
    pub cnvr_top: u32,
}

impl TlvVersion {
    pub fn parse(fields: &[u8]) -> Option<Self> {
        let mut cnvi_top = None;
        let mut cnvr_top = None;
        let mut rest = fields;
        while let [kind, len, tail @ ..] = rest {
            let value = tail.get(..usize::from(*len))?;
            if let [a, b, c, d] = *value {
                let word = Some(u32::from_le_bytes([a, b, c, d]));
                match *kind {
                    TLV_CNVI_TOP => cnvi_top = word,
                    TLV_CNVR_TOP => cnvr_top = word,
                    _ => {}
                }
            }
            rest = tail.get(usize::from(*len)..)?;
        }
        Some(Self {
            cnvi_top: cnvi_top?,
            cnvr_top: cnvr_top?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelIdentity {
    Tlv(TlvVersion),
    Legacy(IntelVersion),
}
