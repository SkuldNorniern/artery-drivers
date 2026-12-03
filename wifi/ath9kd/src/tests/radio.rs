use super::eeprom::{image, words};
use crate::channel::{self, Channel};
use crate::chip::Chip;
use crate::error::Error;
use crate::fake::{Device, Op};
use crate::fixtures::connected;
use crate::keys::Slot;
use crate::radio::Radio;
use crate::tx::{Endpoints, Key};
use std::vec;
use std::vec::Vec;

pub(super) fn ready_device() -> Device {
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

const ENDPOINTS: Endpoints = Endpoints {
    management: 6,
    data: 9,
};

pub(super) fn opened(device: &Device) -> Radio<Device> {
    let wmi = connected(device);
    Radio::open(wmi, ENDPOINTS).expect("radio")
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
    assert!(matches!(
        Radio::open(wmi, ENDPOINTS),
        Err(Error::Chip { .. })
    ));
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
    assert_eq!(sent[..1], [14]);
    assert_eq!(sent[sent.len() - 1], 5);
    assert_eq!(sent[sent.len() - 2], 24);
    assert!(sent.contains(&15) && sent.contains(&6) && sent.contains(&12));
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

fn stream_around(htc_endpoint: u8, status_and_frame: &[u8]) -> Vec<u8> {
    let mut htc_frame = vec![htc_endpoint, 0];
    htc_frame.extend_from_slice(&(status_and_frame.len() as u16).to_be_bytes());
    htc_frame.extend_from_slice(&[0; 4]);
    htc_frame.extend_from_slice(status_and_frame);
    let mut stream = (htc_frame.len() as u16).to_le_bytes().to_vec();
    stream.extend_from_slice(&0x4E00u16.to_le_bytes());
    stream.extend_from_slice(&htc_frame);
    stream.resize(stream.len().next_multiple_of(4), 0);
    stream
}

fn received_beacon() -> Vec<u8> {
    let mut frame = vec![0u8; 36];
    frame[0] = 0x80;
    let mut payload = vec![0u8; 40];
    payload[8..10].copy_from_slice(&36u16.to_be_bytes());
    payload[12] = (-48i8) as u8;
    payload[19] = 0xFF;
    payload.extend_from_slice(&frame);
    payload
}

#[test]
fn attach_creates_the_station_interface_and_its_node() {
    let device = ready_device();
    let mut radio = opened(&device);
    let before = commands(&device).len();
    radio.attach().expect("attach");
    assert_eq!(commands(&device)[before..], [19, 16]);
}

#[test]
fn bind_creates_the_access_point_node_sets_rates_and_writes_the_association() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .tune(Channel::new(6).expect("channel"), 0)
        .expect("tune");
    let before = commands(&device).len();
    radio
        .bind([1, 2, 3, 4, 5, 6], 3, &[2, 4, 11, 22])
        .expect("bind");
    assert_eq!(commands(&device)[before..], [16, 23, 21, 32]);
    assert_eq!(device.state().registers[&0x800C], 0x0003_0000 | 0x0605);
}

#[test]
fn unbind_removes_the_node_and_keys_and_clears_the_association() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio.bind([1, 2, 3, 4, 5, 6], 3, &[2]).expect("bind");
    radio
        .install_key(Slot::Pairwise, &[7; 16], [1, 2, 3, 4, 5, 6])
        .expect("key");
    radio.unbind().expect("unbind");
    let state = device.state();
    assert_eq!(state.registers[&(0x8800 + 32 * 4 + 20)], 7);
    assert_eq!(state.registers[&0x800C], 0);
}

fn probe_request(destination: [u8; 6]) -> Vec<u8> {
    let mut frame = vec![0u8; 30];
    frame[0] = 0x40;
    frame[4..10].copy_from_slice(&destination);
    frame
}

#[test]
fn management_frames_before_binding_go_through_the_interface_node() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .transmit(&probe_request([0xFF; 6]), Key::Clear)
        .expect("transmit");
    let state = device.state();
    let sent = &state.bulk_sent[0];
    assert_eq!(sent[2..4], [0x7E, 0x69]);
    assert_eq!(sent[4], 6);
    assert_eq!(sent[12..14], [0, 0]);
}

#[test]
fn frames_to_the_bound_access_point_use_its_node() {
    let device = ready_device();
    let mut radio = opened(&device);
    let bssid = [1, 2, 3, 4, 5, 6];
    radio.bind(bssid, 3, &[2]).expect("bind");
    radio
        .transmit(&probe_request(bssid), Key::Clear)
        .expect("transmit");
    assert_eq!(device.state().bulk_sent[0][12], 1);
}

#[test]
fn received_frames_are_delivered_with_the_channel_and_signal() {
    let device = ready_device();
    let mut radio = opened(&device);
    radio
        .tune(Channel::new(11).expect("channel"), 0)
        .expect("tune");
    device
        .state()
        .bulk_inbox
        .push_back(stream_around(9, &received_beacon()));
    let mut seen = Vec::new();
    radio
        .poll(|received| seen.push((received.channel, received.status.rssi, received.frame.len())))
        .expect("poll");
    assert_eq!(seen, [(11, -48, 36)]);
}

#[test]
fn frames_on_the_control_and_wmi_endpoints_are_not_delivered_as_receptions() {
    let device = ready_device();
    let mut radio = opened(&device);
    for endpoint in [0, 2] {
        device
            .state()
            .bulk_inbox
            .push_back(stream_around(endpoint, &received_beacon()));
    }
    let mut count = 0;
    radio.poll(|_| count += 1).expect("poll");
    assert_eq!(count, 0);
}

#[test]
fn wmi_events_report_beacon_loss_and_firmware_faults() {
    let device = ready_device();
    let mut radio = opened(&device);
    let event = |id: u16| {
        let mut frame = vec![2, 0, 0, 4, 0, 0, 0, 0];
        frame.extend_from_slice(&id.to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame
    };
    device.state().events.push_back(event(0x1005));
    let poll = radio.poll(|_| {}).expect("poll");
    assert!(poll.beacon_missed && !poll.fatal);
    device.state().events.push_back(event(0x1003));
    device.state().events.push_back(event(0x1007));
    let poll = radio.poll(|_| {}).expect("poll");
    assert!(poll.fatal && !poll.beacon_missed);
}

#[test]
fn a_transfer_with_a_bad_tag_is_dropped_and_later_transfers_still_arrive() {
    let device = ready_device();
    let mut radio = opened(&device);
    let mut bad = stream_around(9, &received_beacon());
    bad[3] = 0;
    device.state().bulk_inbox.push_back(bad);
    device
        .state()
        .bulk_inbox
        .push_back(stream_around(9, &received_beacon()));
    let mut count = 0;
    radio.poll(|_| count += 1).expect("poll");
    assert_eq!(count, 1);
}
