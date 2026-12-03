use crate::error::Error;
use crate::fake::Device;
use crate::fixtures::connected;
use crate::keys::{KeyCache, Slot};

const KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
];
const PEER: [u8; 6] = [0x02, 0, 0, 0, 0, 7];

#[test]
fn pairwise_ccmp_key_is_split_into_the_five_key_words_and_typed_ccm() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    let index = cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("install");
    assert_eq!(index, 4);
    let state = device.state();
    let base = 0x8800 + 32 * 4;
    assert_eq!(state.registers[&base], 0x0302_0100);
    assert_eq!(state.registers[&(base + 4)], 0x0504);
    assert_eq!(state.registers[&(base + 8)], 0x0908_0706);
    assert_eq!(state.registers[&(base + 12)], 0x0B0A);
    assert_eq!(state.registers[&(base + 16)], 0x0F0E_0D0C);
    assert_eq!(state.registers[&(base + 20)], 6);
}

#[test]
fn key_cache_mac_is_shifted_right_one_bit_with_the_unicast_flag() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("install");
    let state = device.state();
    let base = 0x8800 + 32 * 4;
    assert_eq!(state.registers[&(base + 24)], 1);
    assert_eq!(state.registers[&(base + 28)], 0x0380 | 0x8000);
}

#[test]
fn group_key_uses_its_key_id_as_the_slot_and_a_multicast_address_without_the_flag() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    let index = cache
        .install(&mut wmi, Slot::Group(2), &KEY, [0x01, 0, 0x5E, 0, 0, 1])
        .expect("install");
    assert_eq!(index, 2);
    let state = device.state();
    let base = 0x8800 + 32 * 2;
    assert_eq!(state.registers[&(base + 28)] & 0x8000, 0);
    assert!(!cache.has_pairwise());
}

#[test]
fn group_key_id_outside_the_four_wep_slots_is_refused() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    assert_eq!(
        cache.install(&mut wmi, Slot::Group(4), &KEY, PEER),
        Err(Error::Malformed)
    );
}

#[test]
fn pairwise_keys_take_successive_free_slots_and_removal_frees_them() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    let first = cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("first");
    let second = cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("second");
    assert_eq!((first, second), (4, 5));
    cache.remove(&mut wmi, first).expect("remove");
    let again = cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("again");
    assert_eq!(again, 4);
}

#[test]
fn removing_a_key_zeroes_its_words_and_marks_the_entry_clear() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    let index = cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("install");
    cache.remove(&mut wmi, index).expect("remove");
    let state = device.state();
    let base = 0x8800 + 32 * index as u32;
    assert_eq!(state.registers[&base], 0);
    assert_eq!(state.registers[&(base + 28)], 0);
    assert_eq!(state.registers[&(base + 20)], 7);
    assert!(!cache.has_pairwise());
}

#[test]
fn clear_removes_every_installed_key() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    cache
        .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
        .expect("pairwise");
    cache
        .install(&mut wmi, Slot::Group(1), &KEY, PEER)
        .expect("group");
    cache.clear(&mut wmi).expect("clear");
    let state = device.state();
    assert_eq!(state.registers[&(0x8800 + 32 * 4 + 20)], 7);
    assert_eq!(state.registers[&(0x8800 + 32 + 20)], 7);
}

#[test]
fn removing_a_slot_past_the_table_is_refused() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut cache = KeyCache::new();
    assert_eq!(cache.remove(&mut wmi, 64), Err(Error::Malformed));
}
