//! Host controller register offsets and bits, as the UFSHCI standard defines them.

pub const CAP: u32 = 0x00;
pub const CAP_64_ADDRESSING: u32 = 1 << 24;
pub const IS: u32 = 0x20;
pub const IE: u32 = 0x24;
pub const HCS: u32 = 0x30;
pub const HCE: u32 = 0x34;
pub const UTRLBA: u32 = 0x50;
pub const UTRLBAU: u32 = 0x54;
pub const UTRLDBR: u32 = 0x58;
pub const UTRLRSR: u32 = 0x60;
pub const UICCMD: u32 = 0x90;
pub const UICCMDARG1: u32 = 0x94;
pub const UICCMDARG2: u32 = 0x98;
pub const UICCMDARG3: u32 = 0x9C;

pub const IS_UTRCS: u32 = 1 << 0;
pub const IS_UE: u32 = 1 << 2;
pub const IS_UCCS: u32 = 1 << 10;
pub const IS_DFES: u32 = 1 << 11;
pub const IS_HCFES: u32 = 1 << 16;
pub const IS_SBFES: u32 = 1 << 17;
pub const IS_ERRORS: u32 = IS_UE | IS_DFES | IS_HCFES | IS_SBFES;

pub const HCS_DEVICE_PRESENT: u32 = 1 << 0;
pub const HCS_UTRL_READY: u32 = 1 << 1;
pub const HCS_UCRDY: u32 = 1 << 3;
pub const HCE_ENABLE: u32 = 1 << 0;
pub const RUN: u32 = 1 << 0;
/// The low byte of UICCMDARG2 carries the configuration result code of a UIC command. Zero is success.
pub const UIC_RESULT_MASK: u32 = 0xFF;

/// MIPI UniPro and M-PHY attribute identifiers read through DME_GET.
pub const PA_RX_GEAR: u16 = 0x1583;
pub const PA_ACTIVE_RX_DATA_LANES: u16 = 0x1580;
