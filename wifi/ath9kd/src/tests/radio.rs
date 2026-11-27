use super::connected;
use super::eeprom::{image, words};
use crate::channel::{self, Channel};
use crate::chip::Chip;
use crate::error::Error;
use crate::fake::{Device, Op};
use crate::radio::Radio;
use std::vec::Vec;

fn ready_device() -> Device {
    let device = Device::new();
    let bytes = image(|bytes| {
        bytes[12..18].copy_from_slice(&[2, 0, 0, 0, 0, 7]);
        bytes[120] = 112;
        bytes[121] = 172;
        bytes[52 + 20] = 0x08;
        for pier in 0..2usize {
            let base = 123 + pier * 20;
            for index in 0..5u8 {
                bytes[base + index as usize] = 10 + 10 * index;
                bytes[base + 5 + index as usize] = 10 + 10 * index;
                bytes[base + 10 + index as usize] = 20 + 20 * index;
                bytes[base + 15 + index as usize] = 20 + 20 * index;
            }
        }
        for (base, stride) in [(183usize, 5usize), (198, 5), (213, 9)] {
            bytes[base] = 112;
            bytes[base + 1..base + stride].fill(30);
        }
    });
    {
        let mut state = device.state();
        state.registers.insert(0x4020, 0x0014_01FF);
        state.registers.insert(0x7044, 2);
        state.registers.insert(0x2000, 0xA55A);
        for (index, word) in words(&bytes).into_iter().enumerate() {
            state
                .registers
                .insert(0x2000 + 4 * (64 + index as u32), u32::from(word));
        }
        state.clears.insert(0x9860, (0x3, 0));
        state.clears.insert(0x9920, (0x1_0000, 0));
    }
    device
}

fn opened(device: &Device) -> Radio<Device> {
    let wmi = connected(device);
    Radio::open(wmi).expect("radio")
}

fn commands(device: &Device) -> Vec<u16> {
    device
        .state()
        .sent
        .iter()
        .filter(|frame| frame[0] == 2 && frame.len() >= 10)
        .map(|frame| u16::from_be_bytes([frame[8], frame[9]]))
        .collect()
}

#[test]
fn open_identifies_the_chip_reads_the_eeprom_and_takes_its_station_address() {
    let device = ready_device();
    let radio = opened(&device);
    assert_eq!(
        radio.chip,
        Chip {
            version: 0x140,
            revision: 1
        }
    );
    assert_eq!(radio.address, [2, 0, 0, 0, 0, 7]);
    assert_eq!(radio.channel(), None);
}

#[test]
fn open_refuses_a_chip_that_is_not_an_ar9271() {
    let device = ready_device();
    device.state().registers.insert(0x4020, 0xC2);
    let wmi = connected(&device);
    assert!(matches!(Radio::open(wmi), Err(Error::Chip { .. })));
}

#[test]
fn channel_numbers_map_to_2ghz_frequencies_with_channel_14_apart() {
    let frequency = |number| Channel::new(number).expect("channel").frequency();
    assert_eq!(frequency(1), 2412);
    assert_eq!(frequency(6), 2437);
    assert_eq!(frequency(13), 2472);
    assert_eq!(frequency(14), 2484);
    assert!(Channel::new(0).is_none());
    assert!(Channel::new(15).is_none());
}

#[test]
fn delta_slope_for_channel_1_uses_the_scaled_clock_over_the_frequency() {
    assert_eq!(channel::slope(0x6400_0000 / 2412), (21737, 3));
}

#[test]
fn tuning_quiesces_the_target_resets_the_chip_and_restarts_receive_last() {
    let device = ready_device();
    let mut radio = opened(&device);
    let before = commands(&device).len();
    radio
        .tune(Channel::new(6).expect("channel"), 0)
        .expect("tune");
    let sent = commands(&device)[before..].to_vec();
    assert_eq!(sent[..3], [4, 11, 13]);
    let tail = &sent[sent.len() - 2..];
    assert_eq!(tail, [15, 5]);
    assert!(sent.contains(&12));
    assert_eq!(radio.channel(), Channel::new(6));
}

fn tuned(number: u8) -> Device {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .tune(Channel::new(number).expect("channel"), 0)
        .expect("tune");
    device
}

#[test]
fn synthesizer_word_carries_the_channel_frequency_in_fractional_mode() {
    let device = tuned(6);
    let word = device.state().registers[&0x9874];
    assert_eq!(word, (1 << 29) | (1 << 28) | (2437 * 0x1_0000 / 15));
}

#[test]
fn cck_spreading_for_japan_is_enabled_only_on_channel_14() {
    assert_eq!(tuned(6).state().registers[&0xA204] & 0x10, 0);
    assert_eq!(tuned(14).state().registers[&0xA204] & 0x10, 0x10);
}

#[test]
fn tuning_programs_the_station_address_and_clears_the_association() {
    let state = tuned(1);
    let state = state.state();
    assert_eq!(state.registers[&0x8000], u32::from_le_bytes([2, 0, 0, 0]));
    assert_eq!(state.registers[&0x8004] & 0xFFFF, 0x0700);
    assert_eq!(state.registers[&0x8008], 0);
    assert_eq!(state.registers[&0x800C], 0);
}

#[test]
fn association_is_written_back_after_every_reset() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .set_association([1, 2, 3, 4, 5, 6], 5)
        .expect("association");
    radio
        .tune(Channel::new(11).expect("channel"), 0)
        .expect("tune");
    let state = device.state();
    assert_eq!(state.registers[&0x8008], u32::from_le_bytes([1, 2, 3, 4]));
    assert_eq!(state.registers[&0x800C], 0x0005_0000 | 0x0605);
}

#[test]
fn delta_slope_registers_hold_the_mantissa_and_exponent_for_the_channel() {
    let device = tuned(1);
    let state = device.state();
    assert_eq!(state.registers[&0x9814] >> 17, 21737);
    assert_eq!((state.registers[&0x9814] >> 13) & 0xF, 3);
}

#[test]
fn data_queues_get_the_default_edca_parameters() {
    let device = tuned(1);
    let state = device.state();
    assert_eq!(state.registers[&0x1040], 7 | 1023 << 10 | 7 << 20);
    assert_eq!(state.registers[&0x1044], 7 | 1023 << 10 | 3 << 20);
    assert_eq!(state.registers[&0x104C], 1 | 7 << 10 | 2 << 20);
    assert_eq!(state.registers[&0x10CC], 1504 | 0x10_0000);
    assert_eq!(state.registers[&0x1100], 0x1000 | 0x100 | 0x2);
    assert_eq!(state.registers[&0x00A4], 0xF << 16);
}

#[test]
fn only_the_first_reset_gates_the_mac_through_the_power_down_control() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .tune(Channel::new(1).expect("channel"), 0)
        .expect("first");
    let writes = |device: &Device| {
        device
            .state()
            .trace
            .iter()
            .filter(|op| matches!(op, Op::Write(0x5_0044, _)))
            .count()
    };
    assert_eq!(writes(&device), 2);
    radio
        .tune(Channel::new(6).expect("channel"), 0)
        .expect("second");
    assert_eq!(writes(&device), 2);
}

#[test]
fn tune_reports_the_register_that_never_settled() {
    let device = ready_device();
    device.state().clears.clear();
    let mut radio = opened(&device);
    assert_eq!(
        radio.tune(Channel::new(1).expect("channel"), 0),
        Err(Error::Timeout(0x9860))
    );
    assert_eq!(radio.channel(), None);
}

#[test]
fn tx_power_registers_follow_the_eeprom_targets_for_the_channel() {
    let device = tuned(1);
    let state = device.state();
    assert_eq!(state.registers[&0x9934], 0x2828_2828);
    assert_eq!(state.registers[&0x993C], 63);
}

#[test]
fn receive_is_enabled_with_unicast_broadcast_multicast_and_beacons() {
    let device = tuned(1);
    let state = device.state();
    assert_eq!(state.registers[&0x803C], 0x17);
    assert_eq!(state.registers[&0x0008], 4);
    assert_eq!(state.registers[&0x8048] & 0x0200_0020, 0);
}

#[test]
fn radio_calibration_deadline_follows_initial_calibration_time() {
    let device = ready_device();
    let mut radio = opened(&device);
    assert_eq!(radio.deadline(), None);
    radio
        .tune(Channel::new(1).expect("channel"), 50)
        .expect("tune");
    assert_eq!(radio.deadline(), Some(1050));
    radio.tick(2000).expect("tick");
    assert_eq!(radio.deadline(), Some(3000));
}
