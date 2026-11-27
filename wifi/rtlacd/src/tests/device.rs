use super::fake::{Chip, Event};
use super::rig::{container, standard_image, tables, write};
use crate::device::{Device, Error, Images, receive};
use crate::firmware::Image;
use rtlusb::tables::{Kind, Tables};
use softmac::air::Air;
use softmac::link::{BAND_2GHZ, BAND_DUAL};

pub const ADDRESS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

pub fn chip() -> Chip {
    let mut chip = Chip::new();
    let mut physical = vec![0x0F, 0x40 | 0x07, 0xEE, ADDRESS[0]];
    physical.extend([0x2F, 0x40 | 0x08]);
    physical.extend([
        ADDRESS[1], ADDRESS[2], ADDRESS[3], ADDRESS[4], ADDRESS[5], 0xEE, 0xFF,
    ]);
    chip.efuse.fill(0xFF);
    chip.efuse[..physical.len()].copy_from_slice(&physical);
    chip
}

pub fn open<'a>(
    chip: &'a mut Chip,
    image: &'a [u8],
    table: &'a [u8],
) -> Result<Device<'a, &'a mut Chip>, Error> {
    let images = Images {
        firmware: Image::parse(image).unwrap(),
        tables: Tables::parse(table).unwrap(),
    };
    Device::open(chip, &images)
}

fn first(chip: &Chip, predicate: impl Fn(&Event) -> bool) -> usize {
    chip.events.iter().position(predicate).unwrap()
}

fn writes_to(chip: &Chip, address: u16) -> Vec<Vec<u8>> {
    chip.writes()
        .into_iter()
        .filter(|(seen, _)| *seen == address)
        .map(|(_, bytes)| bytes)
        .collect()
}

#[test]
fn bring_up_runs_power_then_firmware_then_efuse_then_mac_baseband_agc_and_radio_in_order() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    open(&mut chip, &image, &table).unwrap();
    let at = |address: u16| {
        first(
            &chip,
            |event| matches!(event, Event::Write { address: seen, .. } if *seen == address),
        )
    };
    let order = [
        at(0x0005),
        at(0x0080),
        first(&chip, |event| matches!(event, Event::Bulk { .. })),
        at(0x0081),
        at(0x00CF),
        at(0x0420),
        at(0x0800),
        at(0x0C00),
        at(0x0C90),
        at(0x0610),
        at(0x0608),
    ];
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
}

#[test]
fn the_station_address_comes_from_the_efuse_and_crypto_stays_off_in_hardware() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let device = open(&mut chip, &image, &table).unwrap();
    assert_eq!(device.address, ADDRESS);
    assert!(chip.writes().contains(&(0x0610, ADDRESS.to_vec())));
    assert!(chip.writes().contains(&(0x0680, vec![0])));
}

#[test]
fn a_blank_efuse_and_tables_without_a_2ghz_band_both_stop_bring_up() {
    let (image, table) = (standard_image(), tables(true));
    let mut blank = Chip::new();
    assert!(matches!(
        open(&mut blank, &image, &table),
        Err(Error::NoAddress)
    ));
    let without = container(&[(Kind::Enable, vec![write(5, 1, 1)])]);
    let mut chip = chip();
    assert!(matches!(
        open(&mut chip, &image, &without),
        Err(Error::Missing(Kind::Mac))
    ));
    assert!(chip.events.is_empty());
}

#[test]
fn the_channel_plan_reaches_5ghz_only_when_the_tables_carry_a_5ghz_band() {
    let image = standard_image();
    let (dual, single) = (tables(true), tables(false));
    let mut a = chip();
    assert_eq!(open(&mut a, &image, &dual).unwrap().plan, BAND_DUAL);
    let mut b = chip();
    let mut device = open(&mut b, &image, &single).unwrap();
    assert_eq!(device.plan, BAND_2GHZ);
    assert!(!device.tune(36));
}

#[test]
fn a_5ghz_channel_applies_the_5ghz_band_once_and_sets_the_band_bits_of_the_radio_register() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    assert!(device.tune(36));
    assert!(device.tune(40));
    assert_eq!(device.channel(), 40);
    let base = 0x0C01 & !(0xFF | 1 << 16 | 1 << 9 | 1 << 8);
    let words: Vec<u32> = writes_to(&chip, 0x0C90)
        .iter()
        .map(|bytes| u32::from_le_bytes(bytes[..4].try_into().unwrap()))
        .collect();
    assert_eq!(
        words[words.len() - 2..],
        [
            0x18 << 20 | (base | 36 | 1 << 16 | 1 << 8) & 0xF_FFFF,
            0x18 << 20 | (base | 40 | 1 << 16 | 1 << 8) & 0xF_FFFF
        ]
    );
    assert_eq!(writes_to(&chip, 0x0808), [vec![5, 0, 0, 0]]);
}

#[test]
fn returning_to_2ghz_applies_the_2ghz_band_and_clears_the_band_bits() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    assert!(device.tune(6));
    assert!(device.tune(149));
    assert!(device.tune(11));
    let band_writes = writes_to(&chip, 0x0808);
    assert_eq!(
        band_writes,
        [vec![2, 0, 0, 0], vec![5, 0, 0, 0], vec![2, 0, 0, 0]]
    );
    let last = writes_to(&chip, 0x0C90).pop().unwrap();
    let word = u32::from_le_bytes(last[..4].try_into().unwrap());
    assert_eq!(word & 0x1_03FF, 11);
}

#[test]
fn channels_outside_the_plan_are_refused_and_leave_the_current_channel_alone() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    assert!(device.tune(1));
    for channel in [0, 14, 35, 166] {
        assert!(!device.tune(channel));
    }
    assert_eq!(device.channel(), 1);
}

#[test]
fn management_frames_use_the_basic_rate_of_the_band_and_data_uses_24_megabits() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    let mut management = vec![0u8; 40];
    management[0] = 0x40;
    let mut data = vec![0u8; 100];
    data[0] = 0x08;
    let rate_of = |device: &mut Device<'_, &mut Chip>| {
        let (_, bytes) = device.queue.start().unwrap();
        let rate = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) & 0x7F;
        device.queue.finish();
        rate
    };
    assert!(device.tune(6));
    assert!(device.transmit(&management));
    assert!(device.transmit(&data));
    assert_eq!(rate_of(&mut device), 0x00);
    assert_eq!(rate_of(&mut device), 0x08);
    assert!(device.tune(36));
    assert!(device.transmit(&management));
    assert_eq!(rate_of(&mut device), 0x04);
    assert!(!device.transmit(&[0; 10]));
}

#[test]
fn received_packets_carry_the_current_channel() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    assert!(device.tune(44));
    let buffer = super::rig::rx_packet(&[1; 30], &[], 0x04, 0);
    let received: Vec<_> = receive(device.channel(), &buffer).collect();
    assert_eq!(received[0].channel, 44);
}

#[test]
fn stopping_runs_the_disable_section() {
    let (image, table) = (standard_image(), tables(true));
    let mut chip = chip();
    let mut device = open(&mut chip, &image, &table).unwrap();
    device.stop();
    assert_eq!(chip.writes().pop().unwrap(), (0x0005, vec![0]));
}
