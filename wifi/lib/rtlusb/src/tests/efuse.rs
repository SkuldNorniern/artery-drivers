use super::fake::Chip;
use crate::bus::Registers;
use crate::efuse::{Error, read_map, station_address};

const MAP_BYTES: usize = 512;
const ADDRESS_OFFSET: usize = 0xD7;

fn map(registers: &mut Registers<Chip>) -> Result<[u8; MAP_BYTES], Error> {
    read_map(registers, 256)
}

fn chip_with(physical: &[u8]) -> Registers<Chip> {
    let mut chip = Chip::new();
    chip.efuse[..physical.len()].copy_from_slice(physical);
    Registers::new(chip)
}

#[test]
fn a_short_header_section_fills_the_words_its_enable_bits_select() {
    let mut registers = chip_with(&[0x1A, 0x11, 0x22, 0x33, 0x44, 0xFF]);
    let map = map(&mut registers).unwrap();
    assert_eq!(
        &map[8..16],
        &[0x11, 0x22, 0xFF, 0xFF, 0x33, 0x44, 0xFF, 0xFF]
    );
    assert_eq!(map[0], 0xFF);
}

#[test]
fn an_extended_header_reaches_sections_beyond_fifteen() {
    let mut registers = chip_with(&[0x2F, 0x30 | 0x0E, 0xAA, 0xBB, 0xFF]);
    let map = map(&mut registers).unwrap();
    let base = (0x30 >> 1 | 0x2F >> 5) * 8;
    assert_eq!(&map[base..base + 2], &[0xAA, 0xBB]);
}

#[test]
fn an_extended_header_with_no_words_enabled_is_skipped() {
    let mut registers = chip_with(&[0x0F, 0x3F, 0x10, 0xFF, 0xFF]);
    let map = map(&mut registers).unwrap();
    assert!(map.iter().all(|byte| *byte == 0xFF));
}

#[test]
fn a_section_past_the_logical_map_is_a_layout_error() {
    let mut registers = chip_with(&[0x0F, 0xF0 | 0x0E, 1, 2, 0xFF]);
    assert_eq!(map(&mut registers), Err(Error::Layout));
}

#[test]
fn a_physical_area_with_no_end_marker_is_a_layout_error() {
    let mut registers = Registers::new(Chip::new());
    registers.bus.efuse = [0x1F; 256];
    assert_eq!(map(&mut registers), Err(Error::Layout));
}

#[test]
fn the_efuse_is_locked_again_after_a_read_even_when_it_fails() {
    let mut registers = chip_with(&[0x0F, 0xF0 | 0x0E, 1, 2, 0xFF]);
    let _ = map(&mut registers);
    let accesses: Vec<u8> = registers
        .bus
        .writes()
        .into_iter()
        .filter(|(address, _)| *address == 0x00CF)
        .map(|(_, bytes)| bytes[0])
        .collect();
    assert_eq!(accesses, [0x69, 0x00]);
}

#[test]
fn a_blank_zero_or_group_address_is_not_a_station_address() {
    let mut map = [0xFFu8; MAP_BYTES];
    assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
    map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].fill(0);
    assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
    map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].copy_from_slice(&[0x03, 1, 2, 3, 4, 5]);
    assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
    map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].copy_from_slice(&[0x02, 1, 2, 3, 4, 5]);
    assert_eq!(
        station_address(&map, ADDRESS_OFFSET),
        Some([0x02, 1, 2, 3, 4, 5])
    );
}
