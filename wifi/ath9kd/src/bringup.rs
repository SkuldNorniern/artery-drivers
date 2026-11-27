use crate::error::Error;
use crate::firmware;
use crate::htc::{Htc, WMI_CONTROL_SERVICE};
use crate::transport::Transport;
use crate::wmi::{Command, Wmi};

const WLAN_TX_PIPE: u8 = 1;
const WMI_UPLINK_PIPE: u8 = 4;
const WMI_DOWNLINK_PIPE: u8 = 3;
const CREDITS: u8 = 33;
const VERSION_MAJOR: u16 = 1;
const VERSION_MINOR: (u16, u16) = (3, 4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

pub fn start<T: Transport>(mut transport: T, image: &[u8]) -> Result<(Wmi<T>, Version), Error> {
    firmware::download(&mut transport, image)?;
    let mut htc = Htc::new(transport);
    htc.wait_ready()?;
    let endpoint = htc.connect_service(WMI_CONTROL_SERVICE, WMI_UPLINK_PIPE, WMI_DOWNLINK_PIPE)?;
    htc.config_pipe(WLAN_TX_PIPE, CREDITS)?;
    htc.setup_complete()?;
    let mut wmi = Wmi::new(htc, endpoint);
    let mut reply = [0u8; 4];
    if wmi.command(Command::GetFwVersion, &[], &mut reply)? < reply.len() {
        return Err(Error::Malformed);
    }
    let version = Version {
        major: u16::from_be_bytes([reply[0], reply[1]]),
        minor: u16::from_be_bytes([reply[2], reply[3]]),
    };
    if version.major != VERSION_MAJOR
        || !(VERSION_MINOR.0..=VERSION_MINOR.1).contains(&version.minor)
    {
        return Err(Error::Version {
            major: version.major,
            minor: version.minor,
        });
    }
    Ok((wmi, version))
}
