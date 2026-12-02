use super::radio::{opened, ready_device};
use crate::driver::Driver;
use crate::radio::Received as Reception;
use crate::rx::Status;
use softmac::air::Air;
use softmac::session::Received;
use std::vec::Vec;
use wifiport::message::{Bind, InstallKey, KeyKind, Refusal};

const BSSID: [u8; 6] = [2, 0, 0, 0, 0, 1];
const KEY_TYPE_AT: usize = 20;
const KEY_INDEX_AT: usize = 21;
const KEY_CACHE_TYPE: u32 = 0x8800 + 4 * 32 + 20;

fn data_frame(protected: bool) -> Vec<u8> {
    let mut frame = Vec::from([0x08, if protected { 0x42 } else { 0x02 }, 0, 0]);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&[2, 0, 0, 0, 0, 2]);
    frame.extend_from_slice(&[2, 0, 0, 0, 0, 9]);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&[1, 2, 3, 4]);
    frame
}

fn pairwise() -> InstallKey {
    InstallKey {
        kind: KeyKind::Pairwise,
        index: 0,
        address: BSSID,
        key: [7; 16],
    }
}

#[test]
fn only_channels_the_chip_can_tune_are_accepted() {
    let device = ready_device();
    let mut driver = Driver::new(opened(&device));
    assert!(driver.tune(6));
    assert!(!driver.tune(0));
    assert!(!driver.tune(15));
}

#[test]
fn a_pairwise_key_lands_in_the_key_cache_and_removal_clears_it() {
    let device = ready_device();
    let mut driver = Driver::new(opened(&device));
    assert_eq!(driver.install_key(&pairwise()), Ok(()));
    assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 6);
    driver.remove_keys();
    assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 7);
}

#[test]
fn an_integrity_key_is_not_a_hardware_key() {
    let device = ready_device();
    let mut driver = Driver::new(opened(&device));
    let integrity = InstallKey {
        kind: KeyKind::Integrity,
        ..pairwise()
    };
    assert_eq!(driver.install_key(&integrity), Err(Refusal::NoKeySlot));
}

#[test]
fn a_protected_frame_goes_out_under_the_pairwise_slot_and_a_clear_one_without_a_key() {
    let device = ready_device();
    let mut driver = Driver::new(opened(&device));
    driver
        .bind(&Bind {
            bssid: BSSID,
            aid: 3,
            open: false,
        })
        .expect("bind");
    driver.install_key(&pairwise()).expect("key");
    assert!(driver.transmit(&data_frame(true)));
    assert!(driver.transmit(&data_frame(false)));
    let state = device.state();
    let [protected, clear] = &state.bulk_sent[..] else {
        panic!("two frames expected");
    };
    assert_eq!((protected[KEY_TYPE_AT], protected[KEY_INDEX_AT]), (2, 4));
    assert_eq!((clear[KEY_TYPE_AT], clear[KEY_INDEX_AT]), (0, 0xFF));
}

#[test]
fn a_bound_station_is_unbound_and_its_keys_dropped_together() {
    let device = ready_device();
    let mut driver = Driver::new(opened(&device));
    driver
        .bind(&Bind {
            bssid: BSSID,
            aid: 3,
            open: false,
        })
        .expect("bind");
    driver.install_key(&pairwise()).expect("key");
    driver.unbind();
    assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 7);
    assert!(driver.transmit(&data_frame(true)));
    let state = device.state();
    assert_eq!(state.bulk_sent[0][KEY_TYPE_AT], 0);
}

#[test]
fn a_reception_carries_its_decryption_into_the_session() {
    let frame = data_frame(false);
    let reception = Reception {
        channel: 6,
        status: Status {
            rssi: -40,
            crc_error: false,
            decrypted: true,
            key_error: false,
        },
        frame: &frame,
    };
    let received = Received::from(reception);
    assert_eq!((received.channel, received.rssi), (6, -40));
    assert!(received.decrypted && !received.fcs_error);
    assert_eq!(received.data, frame.as_slice());
}
