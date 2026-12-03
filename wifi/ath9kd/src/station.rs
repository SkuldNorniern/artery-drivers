use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::{Command, Wmi};

pub const VIF: u8 = 0;
pub const VIF_NODE: u8 = 0;
pub const ACCESS_POINT_NODE: u8 = 1;
pub const MAX_RATES: usize = 30;
const MODE_STATION: u8 = 1;
const RTS_THRESHOLD: u16 = 2304;
const MAX_AMPDU_VIF: u16 = 0xFFFF;
const MAX_AMPDU_LEGACY: u16 = 1 << 13;
const CAP_LIMIT: u32 = 0xFFFF;
const CAP_SUBFRAMES: u8 = 0xFF;
const VIF_BYTES: usize = 12;
const NODE_BYTES: usize = 22;
const RATE_BYTES: usize = 68;
const CAP_BYTES: usize = 8;

pub fn create_vif<T: Transport>(wmi: &mut Wmi<T>, address: [u8; 6]) -> Result<(), Error> {
    let mut params = [0u8; VIF_BYTES];
    params[0] = VIF;
    params[1] = MODE_STATION;
    params[2..8].copy_from_slice(&address);
    params[9..11].copy_from_slice(&RTS_THRESHOLD.to_be_bytes());
    wmi.send(Command::VapCreate, &params)
}

pub fn remove_vif<T: Transport>(wmi: &mut Wmi<T>, address: [u8; 6]) -> Result<(), Error> {
    let mut params = [0u8; VIF_BYTES];
    params[0] = VIF;
    params[1] = MODE_STATION;
    params[2..8].copy_from_slice(&address);
    params[9..11].copy_from_slice(&RTS_THRESHOLD.to_be_bytes());
    wmi.send(Command::VapRemove, &params)
}

fn node(address: [u8; 6], bssid: [u8; 6], index: u8, is_vif_node: bool) -> [u8; NODE_BYTES] {
    let mut params = [0u8; NODE_BYTES];
    params[0..6].copy_from_slice(&address);
    params[6..12].copy_from_slice(&bssid);
    params[12] = index;
    params[13] = VIF;
    params[14] = u8::from(is_vif_node);
    let limit = if is_vif_node {
        MAX_AMPDU_VIF
    } else {
        MAX_AMPDU_LEGACY
    };
    params[19..21].copy_from_slice(&limit.to_be_bytes());
    params
}

pub fn create_vif_node<T: Transport>(wmi: &mut Wmi<T>, address: [u8; 6]) -> Result<(), Error> {
    wmi.send(Command::NodeCreate, &node(address, [0; 6], VIF_NODE, true))
}

pub fn create_access_point<T: Transport>(wmi: &mut Wmi<T>, bssid: [u8; 6]) -> Result<(), Error> {
    wmi.send(
        Command::NodeCreate,
        &node(bssid, bssid, ACCESS_POINT_NODE, false),
    )
}

pub fn remove_access_point<T: Transport>(wmi: &mut Wmi<T>, bssid: [u8; 6]) -> Result<(), Error> {
    wmi.send(
        Command::NodeRemove,
        &node(bssid, bssid, ACCESS_POINT_NODE, false),
    )
}

pub fn set_rates<T: Transport>(wmi: &mut Wmi<T>, rates: &[u8]) -> Result<(), Error> {
    if rates.len() > MAX_RATES {
        return Err(Error::TooLong);
    }
    let mut params = [0u8; RATE_BYTES];
    params[0] = ACCESS_POINT_NODE;
    params[1] = 1;
    params[6] = rates.len() as u8;
    params[7..7 + rates.len()].copy_from_slice(rates);
    wmi.send(Command::RateUpdate, &params)
}

pub fn update_capabilities<T: Transport>(wmi: &mut Wmi<T>, tx_chain_mask: u8) -> Result<(), Error> {
    let mut params = [0u8; CAP_BYTES];
    params[0..4].copy_from_slice(&CAP_LIMIT.to_be_bytes());
    params[4] = CAP_SUBFRAMES;
    params[6] = tx_chain_mask;
    wmi.send(Command::TargetUpdate, &params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::fake::Device;
    use crate::fixtures::connected;
    use std::vec::Vec;

    const ADDRESS: [u8; 6] = [2, 0, 0, 0, 0, 7];
    const BSSID: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];

    fn last_command(device: &Device) -> (u16, Vec<u8>) {
        let state = device.state();
        let frame = state.sent.last().expect("a command");
        (
            u16::from_be_bytes([frame[8], frame[9]]),
            frame[12..].to_vec(),
        )
    }

    #[test]
    fn vif_create_names_the_station_address() {
        let device = Device::new();
        let mut wmi = connected(&device);
        create_vif(&mut wmi, ADDRESS).expect("vif");
        let (command, params) = last_command(&device);
        assert_eq!(command, 19);
        assert_eq!(params[2..8], ADDRESS);
    }

    #[test]
    fn station_node_carries_its_own_address_and_unlimited_aggregation() {
        let device = Device::new();
        let mut wmi = connected(&device);
        create_vif_node(&mut wmi, ADDRESS).expect("node");
        let (command, params) = last_command(&device);
        assert_eq!(command, 16);
        assert_eq!(params.len(), 22);
        assert_eq!(params[..6], ADDRESS);
        assert_eq!(params[6..12], [0; 6]);
        assert_eq!(params[12..15], [0, 0, 1]);
        assert_eq!(params[19..21], [0xFF, 0xFF]);
    }

    #[test]
    fn access_point_node_is_index_one_under_its_bssid() {
        let device = Device::new();
        let mut wmi = connected(&device);
        create_access_point(&mut wmi, BSSID).expect("node");
        let (command, params) = last_command(&device);
        assert_eq!(command, 16);
        assert_eq!(params[..6], BSSID);
        assert_eq!(params[6..12], BSSID);
        assert_eq!(params[12..15], [1, 0, 0]);
        assert_eq!(params[19..21], [0x20, 0x00]);
    }

    #[test]
    fn removing_the_access_point_node_names_the_same_node_index() {
        let device = Device::new();
        let mut wmi = connected(&device);
        remove_access_point(&mut wmi, BSSID).expect("remove");
        let (command, params) = last_command(&device);
        assert_eq!(command, 17);
        assert_eq!(params[12], 1);
    }

    #[test]
    fn rate_update_lists_supported_rates_in_500_kbps_units_with_no_ht_rates() {
        let device = Device::new();
        let mut wmi = connected(&device);
        set_rates(&mut wmi, &[2, 4, 11, 22, 12, 24]).expect("rates");
        let (command, params) = last_command(&device);
        assert_eq!(command, 23);
        assert_eq!(params.len(), 68);
        assert_eq!(params[..2], [1, 1]);
        assert_eq!(params[2..6], [0; 4]);
        assert_eq!(params[6], 6);
        assert_eq!(params[7..13], [2, 4, 11, 22, 12, 24]);
        assert_eq!(params[37], 0);
    }

    #[test]
    fn more_than_thirty_rates_are_refused() {
        let device = Device::new();
        let mut wmi = connected(&device);
        assert_eq!(set_rates(&mut wmi, &[2; 31]), Err(Error::TooLong));
    }
}
