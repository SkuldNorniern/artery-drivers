use crate::eeprom::{self, BYTES, Eeprom, board, pdadc, power};
use crate::error::Error;
use crate::fake::Device;
use crate::fixtures::connected;
use std::vec::Vec;

pub const VERSION: u16 = 0xE00A;

pub fn image(edit: impl FnOnce(&mut [u8; BYTES])) -> [u8; BYTES] {
    let mut bytes = [0u8; BYTES];
    bytes[0..2].copy_from_slice(&(BYTES as u16).to_le_bytes());
    bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
    bytes[18] = 1;
    bytes[19] = 1;
    bytes[120..123].copy_from_slice(&[0xFF; 3]);
    bytes[183] = 0xFF;
    bytes[198] = 0xFF;
    bytes[213] = 0xFF;
    edit(&mut bytes);
    seal(&mut bytes);
    bytes
}

pub fn seal(bytes: &mut [u8; BYTES]) {
    bytes[2..4].fill(0);
    let sum = words(bytes).iter().fold(0u16, |sum, word| sum ^ word);
    bytes[2..4].copy_from_slice(&(sum ^ 0xFFFF).to_le_bytes());
}

pub fn words(bytes: &[u8; BYTES]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

pub fn parsed(edit: impl FnOnce(&mut [u8; BYTES])) -> Eeprom {
    Eeprom::parse(&words(&image(edit))).expect("valid image")
}

fn install(device: &Device, bytes: &[u8; BYTES], magic: u16, swap: bool) {
    let mut state = device.state();
    state.registers.insert(0x2000, u32::from(magic));
    for (index, word) in words(bytes).into_iter().enumerate() {
        let word = if swap { word.swap_bytes() } else { word };
        state
            .registers
            .insert(0x2000 + 4 * (64 + index as u32), u32::from(word));
    }
}

#[test]
fn valid_image_exposes_the_header_fields() {
    let eeprom = parsed(|bytes| {
        bytes[19] = 1;
        bytes[31] = 1;
    });
    assert_eq!(eeprom.revision(), 0x0A);
    assert_eq!(eeprom.tx_mask(), 1);
    assert_eq!(eeprom.tx_gain_kind(), 1);
}

#[test]
fn checksum_that_does_not_fold_to_all_ones_is_refused() {
    let mut bytes = image(|_| {});
    bytes[100] ^= 1;
    assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
}

#[test]
fn wrong_major_version_is_refused() {
    let bytes = image(|bytes| bytes[4..6].copy_from_slice(&0xD00Au16.to_le_bytes()));
    assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
}

#[test]
fn minor_version_below_the_backward_compatible_one_is_refused() {
    let bytes = image(|bytes| bytes[4..6].copy_from_slice(&0xE000u16.to_le_bytes()));
    assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
}

#[test]
fn short_word_list_is_refused() {
    assert_eq!(Eeprom::parse(&[0; 10]), Err(Error::Malformed));
}

#[test]
fn big_endian_flag_makes_multibyte_fields_read_big_endian() {
    let bytes = image(|bytes| {
        bytes[7] = 1;
        bytes[0..2].copy_from_slice(&(BYTES as u16).to_be_bytes());
        bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
        bytes[8..10].copy_from_slice(&0x1234u16.to_be_bytes());
        bytes[52..56].copy_from_slice(&0x0102_0304u32.to_be_bytes());
    });
    let eeprom = Eeprom::parse(&words(&bytes)).expect("valid image");
    assert_eq!(eeprom.revision(), 0x0A);
    assert_eq!(eeprom.regulatory_domain(), 0x1234);
    assert_eq!(eeprom.modal.chain_control, 0x0102_0304);
}

#[test]
fn modal_bias_nibbles_are_split_low_first_for_the_current_modal_version() {
    let eeprom = parsed(|bytes| {
        bytes[52 + 37] = 3;
        bytes[52 + 25] = 0x21;
        bytes[52 + 38] = 0x43;
        bytes[52 + 39] = 0xA5;
        bytes[52 + 26] = 0x65;
        bytes[52 + 40] = 0x87;
        bytes[52 + 41] = 0xC9;
        bytes[52 + 36] = 0xEF;
        bytes[52 + 42] = 0x12;
        bytes[52 + 43] = 0x03;
    });
    let modal = eeprom.modal;
    assert_eq!(modal.output_bias, [1, 2, 3, 4, 5]);
    assert_eq!(modal.driver_bias_1, [5, 6, 7, 8, 9]);
    assert_eq!(modal.driver_bias_2, [0xF, 0xE, 2, 1, 3]);
    assert_eq!(modal.diversity_control_1, 0xA);
    assert_eq!(modal.diversity_control_2, 0xC);
}

#[test]
fn modal_version_one_repeats_the_second_bias_for_the_upper_rates() {
    let eeprom = parsed(|bytes| {
        bytes[52 + 37] = 1;
        bytes[52 + 25] = 0x21;
        bytes[52 + 26] = 0x43;
        bytes[52 + 36] = 0x65;
    });
    assert_eq!(eeprom.modal.output_bias, [1, 2, 2, 2, 2]);
    assert_eq!(eeprom.modal.driver_bias_1, [3, 4, 4, 4, 4]);
    assert_eq!(eeprom.modal.driver_bias_2, [5, 6, 6, 6, 6]);
}

#[test]
fn modal_version_zero_repeats_the_first_bias_everywhere() {
    let eeprom = parsed(|bytes| {
        bytes[52 + 37] = 0;
        bytes[52 + 25] = 0x21;
        bytes[52 + 26] = 0x43;
    });
    assert_eq!(eeprom.modal.output_bias, [1; 5]);
    assert_eq!(eeprom.modal.driver_bias_1, [3; 5]);
    assert_eq!(eeprom.modal.driver_bias_2, [3; 5]);
}

#[test]
fn eeprom_is_read_through_the_register_window_in_batches_of_eight() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let bytes = image(|bytes| bytes[31] = 1);
    install(&device, &bytes, 0xA55A, false);
    let before = device.state().sent.len();
    let eeprom = eeprom::read(&mut wmi).expect("eeprom");
    assert_eq!(eeprom.tx_gain_kind(), 1);
    let reads = device.state().sent.len() - before;
    assert!(reads >= 188 / 8);
}

#[test]
fn eeprom_stored_with_swapped_words_is_read_back_in_order() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let bytes = image(|bytes| bytes[31] = 1);
    install(&device, &bytes, 0x5AA5, true);
    let eeprom = eeprom::read(&mut wmi).expect("eeprom");
    assert_eq!(eeprom.tx_gain_kind(), 1);
}

#[test]
fn eeprom_without_the_magic_word_is_refused() {
    let device = Device::new();
    let mut wmi = connected(&device);
    install(&device, &image(|_| {}), 0x1234, false);
    assert_eq!(eeprom::read(&mut wmi).map(|_| ()), Err(Error::Eeprom));
}

#[test]
fn eeprom_read_gives_up_when_the_window_stays_busy() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x2000, 0x1_0000);
    assert_eq!(
        eeprom::read(&mut wmi).map(|_| ()),
        Err(Error::Timeout(0x407C))
    );
}

#[test]
fn board_values_follow_the_modal_header() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| {
        bytes[52..56].copy_from_slice(&0x0000_00F0u32.to_le_bytes());
        bytes[56..60].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
        bytes[52 + 9] = 0x2A;
        bytes[52 + 12] = 0xC4;
        bytes[52 + 10] = 0x15;
        bytes[52 + 11] = 0x07;
        bytes[52 + 18] = 0x5A;
    });
    board::apply(&mut wmi, &eeprom).expect("board values");
    let state = device.state();
    assert_eq!(state.registers[&0x9964], 0xAABB_CCDD);
    assert_eq!(state.registers[&0x9960], 0x0000_00F0);
    assert_eq!(state.registers[&0x9844], 0x2A << 7);
    assert_eq!(state.registers[&0x9850], 0xC4);
    assert_eq!(state.registers[&0x9864], 0x5A << 12);
    assert_eq!(state.registers[&0x99B8], 0x5A);
    assert_eq!(state.registers[&0x9848], (0x15 << 7) | (0x07 << 14));
    assert_eq!(state.registers[&0xA848], (0x15 << 7) | (0x07 << 14));
}

#[test]
fn rx_attenuation_defaults_to_23_for_early_eeprom_revisions() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| {
        bytes[4..6].copy_from_slice(&0xE002u16.to_le_bytes());
        bytes[52 + 10] = 0x15;
    });
    board::apply(&mut wmi, &eeprom).expect("board values");
    assert_eq!(device.state().registers[&0x9848] & 0x3F80, 23 << 7);
    assert!(!device.state().registers.contains_key(&0xA20C));
}

#[test]
fn output_and_driver_bias_are_programmed_into_the_analog_registers_with_settling() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| {
        bytes[52 + 37] = 3;
        bytes[52 + 25] = 0x21;
        bytes[52 + 26] = 0x05;
        bytes[52 + 36] = 0x07;
    });
    board::apply(&mut wmi, &eeprom).expect("board values");
    let state = device.state();
    assert_eq!(state.registers[&0x7828], (1 << 18) | (2 << 15) | (5 << 21));
    assert_eq!(state.registers[&0x782C], 7 << 29);
    assert!(state.elapsed >= 500);
}

#[test]
fn baseband_scale_applies_only_with_the_original_gain_table() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| bytes[52 + 46] = 2);
    board::apply(&mut wmi, &eeprom).expect("board values");
    assert_eq!(device.state().registers[&0xA278], 0x0210_8421 * 2);
    assert_eq!(device.state().registers[&0xA27C], 0x0000_8021 * 2);
    assert_eq!(device.state().registers[&0xA398], 0x21 * 2);
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| {
        bytes[52 + 46] = 2;
        bytes[31] = 1;
    });
    board::apply(&mut wmi, &eeprom).expect("board values");
    assert!(!device.state().registers.contains_key(&0xA278));
}

fn with_piers(bytes: &mut [u8; BYTES], vpd_offset: u8) {
    bytes[120] = 112;
    bytes[121] = 172;
    bytes[52 + 20] = 0x08;
    for (pier, extra) in [(0usize, 0u8), (1, vpd_offset)] {
        let base = 123 + pier * 20;
        for index in 0..5u8 {
            bytes[base + index as usize] = 10 + 10 * index;
            bytes[base + 5 + index as usize] = 10 + 10 * index;
            bytes[base + 10 + index as usize] = 20 + 20 * index + extra;
            bytes[base + 15 + index as usize] = 20 + 20 * index + extra;
        }
    }
}

#[test]
fn pdadc_table_at_a_pier_extrapolates_below_and_above_the_measured_range() {
    let eeprom = parsed(|bytes| with_piers(bytes, 0));
    let table = pdadc::build(&eeprom, 2412, 0, 1).expect("table");
    assert_eq!(table.boundaries, [25, 58, 58, 58]);
    assert_eq!(table.values[..5], [0, 4, 8, 12, 16]);
    assert_eq!(table.values[5], 20);
    assert_eq!(table.values[24], 96);
    assert_eq!(table.values[25], 104);
    assert_eq!(table.values[26..], [104; 102]);
}

#[test]
fn pdadc_table_between_two_piers_blends_their_vpd_by_frequency() {
    let eeprom = parsed(|bytes| with_piers(bytes, 10));
    let table = pdadc::build(&eeprom, 2442, 0, 1).expect("table");
    assert_eq!(table.values[5], 25);
    assert_eq!(table.values[24], 101);
}

#[test]
fn pdadc_table_without_calibration_piers_is_refused() {
    let eeprom = parsed(|_| {});
    assert!(matches!(
        pdadc::build(&eeprom, 2412, 0, 1),
        Err(Error::Eeprom)
    ));
}

fn with_targets(bytes: &mut [u8; BYTES]) {
    for (base, stride) in [(183usize, 5usize), (198, 5), (213, 9)] {
        for (index, (bin, power)) in [(112u8, 30u8), (172, 40), (0xFF, 0)].iter().enumerate() {
            let at = base + index * stride;
            bytes[at] = *bin;
            bytes[at + 1..at + stride].fill(*power);
        }
    }
}

#[test]
fn target_power_follows_the_nearest_calibrated_channel_and_blends_between_two() {
    let eeprom = parsed(with_targets);
    assert_eq!(power::rates(&eeprom, 2412, 63).ofdm, [30; 4]);
    assert_eq!(power::rates(&eeprom, 2442, 63).ofdm, [35; 4]);
    assert_eq!(power::rates(&eeprom, 2484, 63).cck, [40; 4]);
    assert_eq!(power::rates(&eeprom, 2412, 63).ht20, [30; 8]);
}

#[test]
fn regulatory_limit_and_antenna_gain_cap_every_rate() {
    let eeprom = parsed(|bytes| {
        with_targets(bytes);
        bytes[52 + 8] = 4;
    });
    assert_eq!(power::rates(&eeprom, 2412, 20).ofdm, [16; 4]);
    assert_eq!(power::rates(&eeprom, 2412, 2).ofdm, [0; 4]);
}

#[test]
fn control_edges_cap_rates_by_the_strictest_region_for_that_mode() {
    let eeprom = parsed(|bytes| {
        with_targets(bytes);
        bytes[267] = 0x12;
        bytes[268] = 0x32;
        bytes[279..287].copy_from_slice(&[112, 0x40 | 22, 172, 0x40 | 22, 0xFF, 0, 0xFF, 0]);
        bytes[287..295].copy_from_slice(&[112, 0x40 | 18, 172, 0x40 | 18, 0xFF, 0, 0xFF, 0]);
    });
    assert_eq!(power::rates(&eeprom, 2412, 63).cck, [30; 4]);
    assert_eq!(power::rates(&eeprom, 2412, 63).ofdm, [18; 4]);
}

#[test]
fn rate_registers_carry_the_table_offset_and_leave_tpc_off() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let eeprom = parsed(|bytes| {
        with_piers(bytes, 0);
        with_targets(bytes);
    });
    power::apply(&mut wmi, &eeprom, 2412, 63).expect("power");
    let state = device.state();
    assert_eq!(state.registers[&0x9934], 0x2828_2828);
    assert_eq!(state.registers[&0x993C], 63);
    assert_eq!(state.registers[&0xA258] >> 14 & 3, 0);
    assert_eq!(state.registers[&0xA258] >> 16 & 3, 3);
    assert_eq!(
        state.registers[&0xA26C],
        25 << 4 | 58 << 10 | 58 << 16 | 58 << 22
    );
    assert_eq!(state.registers[&0xA2A0], u32::from_le_bytes([0, 4, 8, 12]));
}
