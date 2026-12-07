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
pub const TLV_IMAGE_TYPE: u8 = 0x1C;
pub const IMAGE_TYPE_MASK: u8 = 0x07;
pub const IMAGE_TYPE_BOOTLOADER: u8 = 0x01;
pub const IMAGE_TYPE_OPERATIONAL: u8 = 0x03;
pub const LEGACY_VARIANT_BOOTLOADER: u8 = 0x06;
pub const LEGACY_VARIANT_OPERATIONAL: u8 = 0x23;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Intel,
    Broadcom,
}

pub struct VendorEntry {
    pub company: u16,
    pub vendor: Vendor,
    pub label: &'static str,
}

pub const VENDORS: &[VendorEntry] = &[
    VendorEntry {
        company: COMPANY_INTEL,
        vendor: Vendor::Intel,
        label: "intel",
    },
    VendorEntry {
        company: COMPANY_BROADCOM,
        vendor: Vendor::Broadcom,
        label: "broadcom",
    },
];

pub fn vendor_of(company: u16) -> Option<Vendor> {
    VENDORS
        .iter()
        .find(|entry| entry.company == company)
        .map(|entry| entry.vendor)
}

impl Vendor {
    pub fn label(self) -> &'static str {
        VENDORS
            .iter()
            .find(|entry| entry.vendor == self)
            .map_or("unknown", |entry| entry.label)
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
    pub image_type: Option<u8>,
}

impl TlvVersion {
    pub fn parse(fields: &[u8]) -> Option<Self> {
        let mut cnvi_top = None;
        let mut cnvr_top = None;
        let mut image_type = None;
        let mut rest = fields;
        while let [kind, len, tail @ ..] = rest {
            let value = tail.get(..usize::from(*len))?;
            match (*kind, value) {
                (TLV_CNVI_TOP, [a, b, c, d]) => {
                    cnvi_top = Some(u32::from_le_bytes([*a, *b, *c, *d]))
                }
                (TLV_CNVR_TOP, [a, b, c, d]) => {
                    cnvr_top = Some(u32::from_le_bytes([*a, *b, *c, *d]))
                }
                (TLV_IMAGE_TYPE, [first, ..]) => image_type = Some(first & IMAGE_TYPE_MASK),
                _ => {}
            }
            rest = tail.get(usize::from(*len)..)?;
        }
        Some(Self {
            cnvi_top: cnvi_top?,
            cnvr_top: cnvr_top?,
            image_type,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Image {
    Bootloader,
    Operational,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelIdentity {
    Tlv(TlvVersion),
    Legacy(IntelVersion),
}

impl IntelIdentity {
    pub fn image(&self) -> Option<Image> {
        match self {
            Self::Tlv(tlv) => match tlv.image_type? {
                IMAGE_TYPE_BOOTLOADER => Some(Image::Bootloader),
                IMAGE_TYPE_OPERATIONAL => Some(Image::Operational),
                _ => None,
            },
            Self::Legacy(version) => match version.fw_variant {
                LEGACY_VARIANT_BOOTLOADER => Some(Image::Bootloader),
                LEGACY_VARIANT_OPERATIONAL => Some(Image::Operational),
                _ => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tlv_image_type_bootloader_and_operational_select_their_image() {
        let tlv = |image_type| {
            IntelIdentity::Tlv(TlvVersion {
                cnvi_top: 0,
                cnvr_top: 0,
                image_type: Some(image_type),
            })
        };
        assert_eq!(tlv(IMAGE_TYPE_BOOTLOADER).image(), Some(Image::Bootloader));
        assert_eq!(
            tlv(IMAGE_TYPE_OPERATIONAL).image(),
            Some(Image::Operational)
        );
    }

    #[test]
    fn each_company_id_in_vendor_table_resolves_to_exactly_one_vendor() {
        for (index, entry) in VENDORS.iter().enumerate() {
            assert_eq!(vendor_of(entry.company), Some(entry.vendor));
            assert!(
                VENDORS[index + 1..]
                    .iter()
                    .all(|other| other.company != entry.company)
            );
        }
    }

    #[test]
    fn tlv_image_type_outside_the_known_set_selects_no_image() {
        let identity = IntelIdentity::Tlv(TlvVersion {
            cnvi_top: 0,
            cnvr_top: 0,
            image_type: Some(0x05),
        });
        assert_eq!(identity.image(), None);
    }
}
