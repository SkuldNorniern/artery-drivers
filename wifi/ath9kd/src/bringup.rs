use crate::error::Error;
use crate::firmware;
use crate::htc::{
    Htc, WMI_BEACON_SERVICE, WMI_CAB_SERVICE, WMI_CONTROL_SERVICE, WMI_DATA_BE_SERVICE,
    WMI_DATA_BK_SERVICE, WMI_DATA_VI_SERVICE, WMI_DATA_VO_SERVICE, WMI_MGMT_SERVICE,
    WMI_UAPSD_SERVICE,
};
use crate::transport::Transport;
use crate::tx::Endpoints;
use crate::wmi::{Command, Wmi};

const WLAN_TX_PIPE: u8 = 1;
const WLAN_RX_PIPE: u8 = 2;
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

pub fn start<T: Transport>(
    mut transport: T,
    image: &[u8],
) -> Result<(Wmi<T>, Version, Endpoints), Error> {
    firmware::download(&mut transport, image)?;
    let mut htc = Htc::new(transport);
    htc.wait_ready()?;
    let endpoint = htc.connect_service(WMI_CONTROL_SERVICE, WMI_UPLINK_PIPE, WMI_DOWNLINK_PIPE)?;
    let mut data = |service| htc.connect_service(service, WLAN_TX_PIPE, WLAN_RX_PIPE);
    data(WMI_BEACON_SERVICE)?;
    data(WMI_CAB_SERVICE)?;
    data(WMI_UAPSD_SERVICE)?;
    let management = data(WMI_MGMT_SERVICE)?;
    data(WMI_DATA_VO_SERVICE)?;
    data(WMI_DATA_VI_SERVICE)?;
    let best_effort = data(WMI_DATA_BE_SERVICE)?;
    data(WMI_DATA_BK_SERVICE)?;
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
    Ok((
        wmi,
        version,
        Endpoints {
            management,
            data: best_effort,
        },
    ))
}
