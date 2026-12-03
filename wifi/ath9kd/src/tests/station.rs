use crate::error::Error;
use crate::fake::Device;
use crate::fixtures::connected;
use crate::station;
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
fn vif_is_created_as_a_station_with_the_rts_threshold() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::create_vif(&mut wmi, ADDRESS).expect("vif");
    let (command, params) = last_command(&device);
    assert_eq!(command, 19);
    assert_eq!(params, [0, 1, 2, 0, 0, 0, 0, 7, 0, 0x09, 0x00, 0]);
}

#[test]
fn vif_node_carries_the_own_address_and_unlimited_aggregation() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::create_vif_node(&mut wmi, ADDRESS).expect("node");
    let (command, params) = last_command(&device);
    assert_eq!(command, 16);
    assert_eq!(params.len(), 22);
    assert_eq!(params[..6], ADDRESS);
    assert_eq!(params[6..12], [0; 6]);
    assert_eq!(params[12..15], [0, 0, 1]);
    assert_eq!(params[19..21], [0xFF, 0xFF]);
}

#[test]
fn access_point_node_is_index_one_with_the_legacy_aggregation_limit() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::create_access_point(&mut wmi, BSSID).expect("node");
    let (command, params) = last_command(&device);
    assert_eq!(command, 16);
    assert_eq!(params[..6], BSSID);
    assert_eq!(params[6..12], BSSID);
    assert_eq!(params[12..15], [1, 0, 0]);
    assert_eq!(params[19..21], [0x20, 0x00]);
}

#[test]
fn access_point_node_removal_names_the_same_node() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::remove_access_point(&mut wmi, BSSID).expect("remove");
    let (command, params) = last_command(&device);
    assert_eq!(command, 17);
    assert_eq!(params[12], 1);
}

#[test]
fn rate_update_lists_legacy_rates_in_half_megabit_units_and_no_ht_rates() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::set_rates(&mut wmi, &[2, 4, 11, 22, 12, 24]).expect("rates");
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
    assert_eq!(station::set_rates(&mut wmi, &[2; 31]), Err(Error::TooLong));
}

#[test]
fn capability_update_sets_the_aggregation_limits_and_transmit_chain_mask() {
    let device = Device::new();
    let mut wmi = connected(&device);
    station::update_capabilities(&mut wmi, 1).expect("capabilities");
    let (command, params) = last_command(&device);
    assert_eq!(command, 24);
    assert_eq!(params, [0, 0, 0xFF, 0xFF, 0xFF, 0, 1, 0]);
}
