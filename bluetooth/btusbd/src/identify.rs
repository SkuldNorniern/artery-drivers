use crate::vendor::{
    INTEL_READ_VERSION, INTEL_TLV_REQUEST, IntelIdentity, IntelVersion, TlvVersion, Vendor,
    vendor_of,
};
use hci::command;
use hci::local::LocalVersion;
use hcilink::link::{Error, Link};
use hcilink::transport::Transport;

const REPLY_BYTES: usize = u8::MAX as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub local: LocalVersion,
    pub vendor: Option<Vendor>,
    pub intel: Option<IntelIdentity>,
}

pub fn identify<T: Transport>(link: &mut Link<T>) -> Result<Identity, Error> {
    let mut reply = [0u8; 16];
    link.command(command::RESET, &[], &mut reply)?;
    let len = link.command(command::READ_LOCAL_VERSION, &[], &mut reply)?;
    let local = LocalVersion::parse(&reply[..len]).map_err(Error::Packet)?;
    let vendor = vendor_of(local.company);
    let intel = match vendor {
        Some(Vendor::Intel) => Some(read_intel(link)?),
        _ => None,
    };
    Ok(Identity {
        local,
        vendor,
        intel,
    })
}

fn read_intel<T: Transport>(link: &mut Link<T>) -> Result<IntelIdentity, Error> {
    let mut reply = [0u8; REPLY_BYTES];
    if let Ok(len) = link.command(INTEL_READ_VERSION, &[INTEL_TLV_REQUEST], &mut reply) {
        let tlv = reply.get(1..len).and_then(TlvVersion::parse);
        if let Some(tlv) = tlv {
            return Ok(IntelIdentity::Tlv(tlv));
        }
    }
    let len = link.command(INTEL_READ_VERSION, &[], &mut reply)?;
    IntelVersion::parse(&reply[..len])
        .map(IntelIdentity::Legacy)
        .map_err(Error::Packet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intel::firmware_name;
    use hci::command;
    use hcilink::test_support::{Controller, LOCAL_BROADCOM};

    const LOCAL_INTEL: [u8; 9] = [0x00, 0x09, 0x00, 0x00, 0x0B, 0x02, 0x00, 0x00, 0x00];
    const INTEL_VERSION: [u8; 10] = [0x00, 0x37, 0x17, 0x10, 0x23, 0x05, 0x01, 0x14, 0x0A, 0x02];
    const TLV_VERSION: [u8; 13] = [
        0x00, 0x10, 0x04, 0x40, 0x00, 0x00, 0x00, 0x11, 0x04, 0x41, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn broadcom_identity_skips_intel_vendor_read() {
        let controller = Controller::default()
            .answer(command::RESET, &[0x00])
            .answer(command::READ_LOCAL_VERSION, &LOCAL_BROADCOM);
        let mut link = Link::new(controller);
        let identity = identify(&mut link).ok();
        assert_eq!(identity.map(|id| id.vendor), Some(Some(Vendor::Broadcom)));
        assert_eq!(identity.map(|id| id.intel), Some(None));
        assert_eq!(identity.map(|id| id.local.lmp_subversion), Some(0x5678));
    }

    #[test]
    fn intel_legacy_version_is_read_after_standard_version() {
        let controller = Controller::default()
            .answer(command::RESET, &[0x00])
            .answer(command::READ_LOCAL_VERSION, &LOCAL_INTEL)
            .answer(INTEL_READ_VERSION, &INTEL_VERSION);
        let mut link = Link::new(controller);
        let identity = identify(&mut link).ok();
        assert_eq!(identity.map(|id| id.vendor), Some(Some(Vendor::Intel)));
        assert_eq!(
            identity.and_then(|id| id.intel),
            Some(IntelIdentity::Legacy(IntelVersion {
                hw_platform: 0x37,
                hw_variant: 0x17,
                hw_revision: 0x10,
                fw_variant: 0x23,
                fw_revision: 0x05,
                fw_build_num: 0x01,
                fw_build_ww: 0x14,
                fw_build_yy: 0x0A,
                fw_patch_num: 0x02,
            }))
        );
    }

    #[test]
    fn intel_tlv_cnvi_and_cnvr_tags_name_firmware_in_hex() {
        let controller = Controller::default()
            .answer(command::RESET, &[0x00])
            .answer(command::READ_LOCAL_VERSION, &LOCAL_INTEL)
            .answer(INTEL_READ_VERSION, &TLV_VERSION);
        let mut link = Link::new(controller);
        let identity = identify(&mut link).expect("identified");
        let intel = identity.intel.expect("intel version");
        assert_eq!(firmware_name(&intel).as_bytes(), b"ibt-0040-0041");
    }

    #[test]
    fn unknown_company_gets_no_vendor_hook() {
        let mut local = LOCAL_BROADCOM;
        local[5] = 0x34;
        local[6] = 0x12;
        let controller = Controller::default()
            .answer(command::RESET, &[0x00])
            .answer(command::READ_LOCAL_VERSION, &local);
        let identity = identify(&mut Link::new(controller)).ok();
        assert_eq!(identity.map(|id| id.vendor), Some(None));
    }
}
