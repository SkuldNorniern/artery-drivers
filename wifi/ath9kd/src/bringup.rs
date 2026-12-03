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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;
    use crate::fixtures::firmware_image;
    use crate::transport::Fault;
    use std::vec::Vec;

    #[test]
    fn firmware_download_sends_every_byte_in_blocks_of_at_most_512_then_starts() {
        let device = Device::new();
        start(device.clone(), &firmware_image(1300)).expect("bring-up");
        let state = device.state();
        let (start_request, blocks) = state.downloads.split_last().expect("start request");
        assert_eq!(*start_request, (0x31, 0x9030, Vec::new()));
        assert!(blocks.iter().all(|(_, _, data)| data.len() <= 512));
        let sent: usize = blocks.iter().map(|(_, _, data)| data.len()).sum();
        assert_eq!(sent, 1300);
    }

    #[test]
    fn empty_firmware_is_refused_before_any_transfer() {
        let device = Device::new();
        let result = start(device.clone(), &[]);
        assert!(matches!(result, Err(Error::EmptyFirmware)));
        assert!(device.state().downloads.is_empty());
    }

    #[test]
    fn firmware_larger_than_the_load_window_is_refused_before_any_transfer() {
        let device = Device::new();
        let result = start(device.clone(), &firmware_image(0x402001));
        assert!(matches!(result, Err(Error::FirmwareTooLarge)));
        assert!(device.state().downloads.is_empty());
    }

    #[test]
    fn wmi_commands_use_the_endpoint_the_target_assigns_on_connect() {
        let device = Device::new();
        device.state().set_wmi_endpoint(5);
        let (_, version, _) = start(device.clone(), &firmware_image(64)).expect("bring-up");
        assert_eq!((version.major, version.minor), (1, 4));
        let state = device.state();
        assert_eq!(state.sent[11][0], 5);
    }

    #[test]
    fn connect_refusal_reported_by_the_target_is_surfaced_as_a_refusal() {
        let device = Device::new();
        device.state().connect_status = 1;
        let result = start(device, &firmware_image(64));
        assert!(matches!(result, Err(Error::Refused(1))));
    }

    #[test]
    fn connect_endpoint_outside_the_target_range_is_refused() {
        for endpoint in [0u8, 22] {
            let device = Device::new();
            device.state().connect_endpoint = endpoint;
            let result = start(device, &firmware_image(64));
            assert!(matches!(result, Err(Error::BadEndpoint(e)) if e == endpoint));
        }
    }

    #[test]
    fn target_that_never_reports_ready_times_out_instead_of_hanging() {
        let device = Device::new();
        device.state().ready = false;
        let result = start(device, &firmware_image(64));
        assert!(matches!(result, Err(Error::Transport(Fault::Timeout))));
    }

    #[test]
    fn firmware_versions_outside_1_3_to_1_4_are_refused() {
        for (major, minor) in [(1, 2), (1, 5), (2, 3)] {
            let device = Device::new();
            device.state().version = (major, minor);
            let result = start(device, &firmware_image(64));
            assert!(matches!(
                result,
                Err(Error::Version { major: a, minor: b }) if a == major && b == minor
            ));
        }
    }

    #[test]
    fn data_services_connect_before_the_pipe_credits_are_configured() {
        let device = Device::new();
        let (_, _, endpoints) = start(device.clone(), &firmware_image(64)).expect("bring-up");
        let state = device.state();
        let services: Vec<u16> = state.sent[..9]
            .iter()
            .map(|frame| u16::from_be_bytes([frame[10], frame[11]]))
            .collect();
        assert_eq!(
            services,
            [
                0x100, 0x101, 0x102, 0x103, 0x104, 0x105, 0x106, 0x107, 0x108
            ]
        );
        for frame in &state.sent[1..9] {
            assert_eq!(frame[8 + 6..8 + 8], [2, 1]);
        }
        assert_eq!(state.sent[9][8..], [0, 5, 1, 33]);
        assert_ne!(endpoints.management, endpoints.data);
    }
}
