use crate::link::{Error, Link};
use crate::transport::Transport;
use crate::vendor::{
    INTEL_READ_VERSION, INTEL_TLV_REQUEST, IntelIdentity, IntelVersion, TlvVersion, Vendor,
    vendor_of,
};
use hci::command;
use hci::local::LocalVersion;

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
