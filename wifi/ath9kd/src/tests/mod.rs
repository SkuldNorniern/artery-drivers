use crate::bringup::start;
use crate::error::Error;
use crate::fake::Device;
use crate::htc;
use crate::regs::{WRITES_PER_COMMAND, Write};
use crate::transport::Fault;
use crate::wmi::{Command, Wmi};
mod calib;
mod chip;
mod driver;
mod eeprom;
mod frames;
mod gain;
mod keys;
mod radio;
mod reset;
mod station;

use std::vec;
use std::vec::Vec;

pub(crate) fn image(length: usize) -> Vec<u8> {
    vec![0xA5; length]
}

pub(crate) fn connected(device: &Device) -> Wmi<Device> {
    let (wmi, _, _) =
        start(device.clone(), &image(64)).expect("bring-up against the scripted device");
    wmi
}

#[test]
fn firmware_download_sends_512_byte_blocks_then_the_text_address() {
    let device = Device::new();
    start(device.clone(), &image(1300)).expect("bring-up");
    let state = device.state();
    let downloads = &state.downloads;
    assert_eq!(downloads.len(), 4);
    assert_eq!(downloads[0], (0x30, 0x5010, vec![0xA5; 512]));
    assert_eq!(downloads[1], (0x30, 0x5012, vec![0xA5; 512]));
    assert_eq!(downloads[2], (0x30, 0x5014, vec![0xA5; 276]));
    assert_eq!(downloads[3], (0x31, 0x9030, Vec::new()));
}

#[test]
fn empty_firmware_is_refused_before_any_transfer() {
    let device = Device::new();
    let result = start(device.clone(), &[]);
    assert!(matches!(result, Err(Error::EmptyFirmware)));
    assert!(device.state().downloads.is_empty());
}

#[test]
fn firmware_longer_than_the_load_window_is_refused_before_any_transfer() {
    let device = Device::new();
    let result = start(device.clone(), &image(0x402001));
    assert!(matches!(result, Err(Error::FirmwareTooLarge)));
    assert!(device.state().downloads.is_empty());
}

#[test]
fn bringup_connects_wmi_on_the_endpoint_the_target_assigns() {
    let device = Device::new();
    device.state().set_wmi_endpoint(5);
    let (_, version, _) = start(device.clone(), &image(64)).expect("bring-up");
    assert_eq!((version.major, version.minor), (1, 4));
    let state = device.state();
    let sent = &state.sent;
    assert_eq!(sent[0][..8], [0, 0, 0, 10, 0, 0, 0, 0]);
    assert_eq!(sent[0][8..], [0, 2, 1, 0, 0, 0, 3, 4, 0, 0]);
    assert_eq!(sent[9][8..], [0, 5, 1, 33]);
    assert_eq!(sent[10][8..], [0, 4]);
    assert_eq!(sent[11][0], 5);
}

#[test]
fn connect_refusal_status_is_reported_as_refused() {
    let device = Device::new();
    device.state().connect_status = 1;
    let result = start(device, &image(64));
    assert!(matches!(result, Err(Error::Refused(1))));
}

#[test]
fn connect_endpoint_outside_the_target_range_is_refused() {
    for endpoint in [0u8, 22] {
        let device = Device::new();
        device.state().connect_endpoint = endpoint;
        let result = start(device, &image(64));
        assert!(matches!(result, Err(Error::BadEndpoint(e)) if e == endpoint));
    }
}

#[test]
fn target_that_never_reports_ready_times_out_instead_of_hanging() {
    let device = Device::new();
    device.state().ready = false;
    let result = start(device, &image(64));
    assert!(matches!(result, Err(Error::Transport(Fault::Timeout))));
}

#[test]
fn firmware_version_outside_the_supported_range_is_refused() {
    for (major, minor) in [(1, 2), (1, 5), (2, 3)] {
        let device = Device::new();
        device.state().version = (major, minor);
        let result = start(device, &image(64));
        assert!(matches!(
            result,
            Err(Error::Version { major: a, minor: b }) if a == major && b == minor
        ));
    }
}

#[test]
fn command_skips_events_and_replies_that_carry_another_sequence_number() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().noise = true;
    let mut reply = [0u8; 4];
    let count = wmi
        .command(Command::GetFwVersion, &[], &mut reply)
        .expect("reply after the noise");
    assert_eq!(count, 4);
    assert_eq!(reply, [0, 1, 0, 4]);
}

#[test]
fn command_gives_up_after_a_bounded_number_of_unrelated_frames() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().chatter = true;
    let mut reply = [0u8; 4];
    let result = wmi.command(Command::GetFwVersion, &[], &mut reply);
    assert!(matches!(result, Err(Error::NoReply)));
}

#[test]
fn each_command_carries_its_id_and_the_next_sequence_number_big_endian() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let before = device.state().sent.len();
    let mut reply = [0u8; 4];
    wmi.command(Command::GetFwVersion, &[], &mut reply)
        .expect("version");
    let state = device.state();
    let frame = &state.sent[before];
    assert_eq!(frame[..4], [2, 0, 0, 4]);
    assert_eq!(frame[8..], [0, 3, 0, 2]);
}

#[test]
fn register_writes_are_split_into_commands_of_at_most_sixty_two_entries() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let before = device.state().sent.len();
    let writes: Vec<Write> = (0..70)
        .map(|i| Write {
            address: 0x9800 + 4 * i,
            value: i,
        })
        .collect();
    wmi.write(writes.iter().copied()).expect("writes");
    let state = device.state();
    let sent = &state.sent[before..];
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].len(), 8 + 4 + WRITES_PER_COMMAND * 8);
    assert_eq!(sent[1].len(), 8 + 4 + 8 * 8);
    drop(state);
    assert_eq!(wmi.read(0x9800 + 4 * 69), Ok(69));
}

#[test]
fn register_read_returns_the_value_written_to_that_address() {
    let device = Device::new();
    let mut wmi = connected(&device);
    wmi.write([Write {
        address: 0x7000,
        value: 0xDEAD_BEEF,
    }])
    .expect("write");
    assert_eq!(wmi.read(0x7000), Ok(0xDEAD_BEEF));
    assert_eq!(wmi.read(0x7004), Ok(0));
}

#[test]
fn read_modify_write_clears_then_sets_bits_in_one_command() {
    let device = Device::new();
    let mut wmi = connected(&device);
    wmi.write([Write {
        address: 0x1000,
        value: 0xF0,
    }])
    .expect("write");
    wmi.read_modify_write(0x1000, 0x1, 0xF0).expect("rmw");
    assert_eq!(wmi.read(0x1000), Ok(0x1));
}

#[test]
fn htc_frame_length_is_big_endian_and_follows_the_header() {
    let mut out = [0u8; 16];
    let total = htc::encode(3, &[1, 2, 3], &mut out).expect("encode");
    assert_eq!(out[..total], [3, 0, 0, 3, 0, 0, 0, 0, 1, 2, 3]);
}

#[test]
fn frame_with_a_trailer_is_refused_rather_than_misread() {
    let frame = [0, 2, 0, 0, 0, 0, 0, 0];
    assert!(matches!(htc::decode(&frame), Err(Error::Malformed)));
}

#[test]
fn frame_claiming_more_payload_than_it_holds_is_malformed() {
    let frame = [0, 0, 0, 9, 0, 0, 0, 0, 1, 2];
    assert!(matches!(htc::decode(&frame), Err(Error::Malformed)));
}

#[test]
fn htc_frame_larger_than_its_output_buffer_is_refused() {
    let mut out = [0u8; 8];
    assert!(matches!(
        htc::encode(0, &[0; 4], &mut out),
        Err(Error::TooLong)
    ));
}

#[test]
fn mode_column_follows_band_and_channel_width() {
    use crate::ini::ChannelMode;
    let column = |five_ghz, ht40| ChannelMode { five_ghz, ht40 }.column();
    assert_eq!(column(true, false), 1);
    assert_eq!(column(true, true), 2);
    assert_eq!(column(false, true), 3);
    assert_eq!(column(false, false), 4);
}

#[test]
fn two_gigahertz_twenty_mhz_load_writes_the_fourth_mode_column() {
    use crate::ini::{self, ChannelMode, TxGain};
    let device = Device::new();
    let mut wmi = connected(&device);
    ini::load(
        &mut wmi,
        ChannelMode {
            five_ghz: false,
            ht40: false,
        },
        TxGain::Normal,
    )
    .expect("initial values");
    assert_eq!(wmi.read(0x1030), Ok(0x160));
    assert_eq!(wmi.read(0x9830), Ok(0));
    assert_eq!(wmi.read(0x9800), Ok(0x7));
}

#[test]
fn cck_detect_keeps_the_bits_outside_the_weak_signal_mask() {
    use crate::ini;
    let device = Device::new();
    device.state().registers.insert(0xA208, 0xFFFF_FFC0);
    let mut wmi = connected(&device);
    ini::load_ani(&mut wmi, 1).expect("ani values");
    assert_eq!(wmi.read(0xA208), Ok(0xFFFF_FFC8));
}

#[test]
fn bringup_connects_every_data_service_on_the_wlan_pipes_before_pipe_credits() {
    let device = Device::new();
    let (_, _, endpoints) = start(device.clone(), &image(64)).expect("bring-up");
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
