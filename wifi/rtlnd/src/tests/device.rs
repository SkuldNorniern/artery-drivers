use super::fake::{Chip, Event};
use super::rig::{container, firmware_bytes, full_tables, rx_packet, write};
use crate::device::{Device, Error, Images, receive};
use crate::firmware::{self, Image};
use rtlusb::tables::{Kind, Tables};
use softmac::air::Air;

pub const ADDRESS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

pub fn chip() -> Chip {
    let mut chip = Chip::new();
    let mut physical = vec![0x4F, 0x30 | 0x07, 0xEE, ADDRESS[0]];
    physical.extend([
        0x6F,
        0x30 | 0x08,
        ADDRESS[1],
        ADDRESS[2],
        ADDRESS[3],
        ADDRESS[4],
    ]);
    physical.extend([ADDRESS[5], 0xEE, 0xFF]);
    chip.efuse.fill(0xFF);
    chip.efuse[..physical.len()].copy_from_slice(&physical);
    chip.expected_firmware = firmware_bytes(5000)[firmware::HEADER_BYTES..].to_vec();
    chip
}

pub fn open(chip: &mut Chip) -> Result<Device<&mut Chip>, Error> {
    let firmware = firmware_bytes(5000);
    let tables = full_tables();
    open_with(chip, &firmware, &tables)
}

pub fn open_with<'a>(
    chip: &'a mut Chip,
    firmware: &[u8],
    tables: &[u8],
) -> Result<Device<&'a mut Chip>, Error> {
    let images = Images {
        firmware: Image::parse(firmware).map_err(Error::Firmware)?,
        tables: Tables::parse(tables).unwrap(),
    };
    Device::open(chip, &images)
}

fn first_write(chip: &Chip, address: u16) -> usize {
    chip.events
        .iter()
        .position(|event| matches!(event, Event::Write { address: seen, .. } if *seen == address))
        .unwrap_or_else(|| panic!("no write to {address:#06x}"))
}

#[test]
fn bring_up_runs_power_then_firmware_then_efuse_then_mac_baseband_agc_and_radio_in_order() {
    let mut chip = chip();
    open(&mut chip).unwrap();
    let order = [
        first_write(&chip, 0x0005),
        first_write(&chip, 0x0100),
        first_write(&chip, 0x1000),
        first_write(&chip, 0x00CF),
        first_write(&chip, 0x0420),
        first_write(&chip, 0x0800),
        first_write(&chip, 0x0C00),
        first_write(&chip, 0x0840),
        first_write(&chip, 0x0610),
        first_write(&chip, 0x0608),
    ];
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
}

#[test]
fn the_station_address_from_the_efuse_is_programmed_and_reported() {
    let mut chip = chip();
    let device = open(&mut chip).unwrap();
    assert_eq!(device.address, ADDRESS);
    assert!(chip.writes().contains(&(0x0610, ADDRESS.to_vec())));
}

#[test]
fn hardware_crypto_is_off_and_the_receive_filter_takes_unicast_group_and_broadcast_frames() {
    let mut chip = chip();
    open(&mut chip).unwrap();
    let writes = chip.writes();
    assert!(writes.contains(&(0x0680, vec![0])));
    let rcr = writes
        .iter()
        .find(|(address, _)| *address == 0x0608)
        .unwrap();
    let value = u32::from_le_bytes(rcr.1[..4].try_into().unwrap());
    assert_eq!(value & 0b1110, 0b1110);
    assert_ne!(value & 1 << 28, 0);
    assert_eq!(value & 1, 0);
    assert!(writes.contains(&(0x06A0, vec![0xFF, 0xFF])));
    assert!(writes.contains(&(0x06A4, vec![0xFF, 0xFF])));
}

#[test]
fn tables_missing_a_required_section_are_refused_before_any_register_is_touched() {
    let mut chip = chip();
    let tables = container(&[(Kind::Enable, vec![write(5, 1, 1)]), (Kind::Mac, vec![])]);
    let result = open_with(&mut chip, &firmware_bytes(5000), &tables);
    assert!(matches!(result, Err(Error::Missing(Kind::Baseband))));
    assert!(chip.events.is_empty());
}

#[test]
fn a_blank_efuse_stops_bring_up_with_no_address() {
    let mut chip = chip();
    chip.efuse.fill(0xFF);
    assert!(matches!(open(&mut chip), Err(Error::NoAddress)));
}

#[test]
fn a_firmware_the_chip_rejects_stops_bring_up_before_the_efuse_is_read() {
    let mut chip = chip();
    chip.expected_firmware = vec![1; 10];
    assert!(matches!(
        open(&mut chip),
        Err(Error::Firmware(firmware::Error::Checksum))
    ));
    assert!(!chip.writes().iter().any(|(address, _)| *address == 0x00CF));
}

#[test]
fn a_configuration_with_no_bulk_endpoints_stops_bring_up_before_any_register_write() {
    let mut chip = chip();
    chip.configuration.truncate(18);
    chip.configuration[2] = 18;
    assert!(matches!(open(&mut chip), Err(Error::Endpoints(_))));
    assert!(chip.events.is_empty());
}

#[test]
fn a_channel_change_rewrites_only_the_channel_number_of_the_radio_register() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    assert!(device.tune(6));
    assert_eq!(device.channel(), 6);
    assert!(device.tune(14));
    let words: Vec<u32> = chip
        .writes()
        .into_iter()
        .filter(|(address, _)| *address == 0x0840)
        .map(|(_, bytes)| u32::from_le_bytes(bytes[..4].try_into().unwrap()))
        .collect();
    assert_eq!(
        words[words.len() - 2..],
        [0x18 << 20 | 0x0C06, 0x18 << 20 | 0x0C0E]
    );
}

#[test]
fn channels_outside_the_2ghz_band_are_refused_and_leave_the_current_channel_alone() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    assert!(device.tune(1));
    assert!(!device.tune(0));
    assert!(!device.tune(15));
    assert!(!device.tune(36));
    assert_eq!(device.channel(), 1);
}

#[test]
fn a_radio_table_that_never_programs_the_channel_register_refuses_every_channel() {
    let mut chip = chip();
    let tables = container(&[
        (Kind::Enable, vec![]),
        (Kind::Mac, vec![]),
        (Kind::Baseband, vec![]),
        (Kind::Agc, vec![]),
        (Kind::Radio, vec![]),
    ]);
    let mut device = open_with(&mut chip, &firmware_bytes(5000), &tables).unwrap();
    assert!(!device.tune(6));
}

#[test]
fn stopping_runs_the_disable_section() {
    let mut chip = chip();
    let tables = full_tables();
    let parsed = Tables::parse(&tables).unwrap();
    let mut device = open(&mut chip).unwrap();
    device.stop(&parsed);
    let last = chip.writes().pop().unwrap();
    assert_eq!(last, (0x0005, vec![0]));
}

#[test]
fn management_frames_queue_on_the_first_endpoint_at_the_basic_rate_and_data_on_the_second() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    assert!(device.tune(6));
    let mut management = vec![0u8; 40];
    management[0] = 0x40;
    management[4] = 0xFF;
    management[22] = 0x30;
    management[23] = 0x01;
    assert!(device.transmit(&management));
    let mut data = vec![0u8; 100];
    data[0] = 0x08;
    data[4] = 0x02;
    assert!(device.transmit(&data));
    let (endpoint, bytes) = device.queue.start().unwrap();
    assert_eq!(endpoint, 0x02);
    let words: Vec<u32> = bytes[..32]
        .chunks(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    assert_eq!(words[0] & 0xFFFF, 40);
    assert_ne!(words[0] & 1 << 24, 0);
    assert_eq!(words[1] >> 8 & 0x1F, 0x12);
    assert_eq!(words[3] >> 16 & 0xFFF, 0x013);
    assert_eq!(words[5] & 0x3F, 0x00);
    device.queue.finish();
    let (endpoint, bytes) = device.queue.start().unwrap();
    assert_eq!(endpoint, 0x03);
    assert_eq!(
        u32::from_le_bytes(bytes[20..24].try_into().unwrap()) & 0x3F,
        0x08
    );
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()) >> 8 & 0x1F,
        0
    );
}

#[test]
fn a_frame_shorter_than_an_802_11_header_is_not_queued() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    assert!(!device.transmit(&[0x08; 10]));
    assert!(device.queue.start().is_none());
}

#[test]
fn received_packets_carry_the_current_channel_the_signal_and_the_crc_verdict() {
    let mut chip = chip();
    let mut device = open(&mut chip).unwrap();
    assert!(device.tune(11));
    let mut buffer = rx_packet(&[1; 30], &[0x28, 0, 0, 0, 0, 0, 0, 0], 0, 0x04, 1 << 26);
    buffer.extend(rx_packet(&[2; 30], &[], 0, 0x04, 1 << 14));
    let received: Vec<_> = receive(device.channel(), &buffer).collect();
    assert_eq!(received.len(), 2);
    assert_eq!((received[0].channel, received[0].rssi), (11, -30));
    assert!(!received[0].fcs_error);
    assert!(received[1].fcs_error);
}
