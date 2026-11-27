use super::fake::{Chip, Event};
use super::rig::{image, payload, standard_image, tables};
use crate::firmware::{CHUNK_BYTES, Error, Image, download};
use rtlusb::bus::Registers;
use rtlusb::tables::{Kind, Tables};
use usbgrant::descriptor::Endpoint;

const ENDPOINT: Endpoint = Endpoint {
    address: 0x02,
    max_packet: 512,
};

fn run(chip: Chip, bytes: &[u8]) -> (Registers<Chip>, Result<(), Error>) {
    let table = tables(true);
    let tables = Tables::parse(&table).unwrap();
    let image = Image::parse(bytes).unwrap();
    let mut registers = Registers::new(chip);
    let result = download(&mut registers, &tables, &image, ENDPOINT);
    (registers, result)
}

#[test]
fn an_image_lists_its_sections_with_their_load_addresses_and_its_version() {
    let bytes = standard_image();
    let parsed = Image::parse(&bytes).unwrap();
    assert_eq!(parsed.version, 0x0123);
    let sections: Vec<_> = parsed
        .sections()
        .map(|s| (s.address, s.data.len()))
        .collect();
    assert_eq!(sections, [(0x0020_0000, 5000), (0x0030_0000, 100)]);
}

#[test]
fn an_image_with_a_bad_magic_version_count_or_layout_is_refused() {
    let good = standard_image();
    let mut magic = good.clone();
    magic[0] = b'X';
    assert_eq!(Image::parse(&magic), Err(Error::Magic));
    let mut version = good.clone();
    version[4] = 2;
    assert_eq!(Image::parse(&version), Err(Error::Version));
    assert_eq!(Image::parse(&good[..6]), Err(Error::Short));
    let mut none = good.clone();
    none[5] = 0;
    assert_eq!(Image::parse(&none), Err(Error::Layout));
    let mut many = good.clone();
    many[5] = 5;
    assert_eq!(Image::parse(&many), Err(Error::Layout));
    assert_eq!(Image::parse(&good[..good.len() - 1]), Err(Error::Layout));
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(Image::parse(&trailing), Err(Error::Layout));
    assert_eq!(
        Image::parse(&image(&[(0x0020_0002, payload(8, 0))])),
        Err(Error::Layout)
    );
    assert_eq!(
        Image::parse(&image(&[(0x0020_0000, vec![])])),
        Err(Error::Layout)
    );
}

#[test]
fn every_section_reaches_its_load_address_in_chunks_through_the_management_endpoint() {
    let bytes = standard_image();
    let (registers, result) = run(Chip::new(), &bytes);
    result.unwrap();
    let chip = &registers.bus;
    let mut dmem: Vec<u8> = Vec::new();
    for index in 0..5000usize.div_ceil(CHUNK_BYTES) {
        dmem.extend(&chip.memory[&(0x0020_0000 + (index * CHUNK_BYTES) as u32)]);
    }
    assert_eq!(dmem, payload(5000, 1));
    assert_eq!(chip.memory[&0x0030_0000], payload(100, 9));
    assert_eq!(chip.bulks().len(), 4);
    assert!(chip.bulks().iter().all(|(endpoint, _)| *endpoint == 0x02));
}

#[test]
fn each_chunk_travels_behind_a_beacon_queue_descriptor_that_carries_its_length() {
    let bytes = standard_image();
    let (registers, result) = run(Chip::new(), &bytes);
    result.unwrap();
    let (_, first) = &registers.bus.bulks()[0];
    let word =
        |index: usize| u32::from_le_bytes(first[index * 4..index * 4 + 4].try_into().unwrap());
    assert_eq!(word(0) & 0xFFFF, CHUNK_BYTES as u32);
    assert_eq!(word(0) >> 16 & 0xFF, 48);
    assert_eq!(word(1) >> 8 & 0x1F, 0x10);
    assert_eq!(
        first.len(),
        48 + CHUNK_BYTES + usize::from((48 + CHUNK_BYTES).is_multiple_of(512))
    );
}

#[test]
fn the_first_chunk_of_a_section_resets_the_checksum_and_later_ones_continue_it() {
    let bytes = standard_image();
    let (registers, result) = run(Chip::new(), &bytes);
    result.unwrap();
    let controls: Vec<u32> = registers
        .bus
        .writes()
        .into_iter()
        .filter(|(address, _)| *address == 0x1208)
        .map(|(_, bytes)| u32::from_le_bytes(bytes[..4].try_into().unwrap()))
        .collect();
    let reset = 1 << 25;
    let keep = 1 << 24;
    assert_eq!(controls.len(), 4);
    assert_ne!(controls[0] & reset, 0);
    assert_ne!(controls[1] & keep, 0);
    assert_ne!(controls[2] & keep, 0);
    assert_ne!(controls[3] & reset, 0);
    assert!(controls.iter().all(|control| control & (1 << 29) != 0));
}

#[test]
fn the_prepare_table_runs_before_the_first_packet_and_the_start_table_after_the_last_copy() {
    let bytes = standard_image();
    let (registers, result) = run(Chip::new(), &bytes);
    result.unwrap();
    let events = &registers.bus.events;
    let position = |predicate: &dyn Fn(&Event) -> bool| events.iter().position(predicate).unwrap();
    let prepare = position(&|event| {
        matches!(
            event,
            Event::Write {
                address: 0x0080,
                ..
            }
        )
    });
    let first_bulk = position(&|event| matches!(event, Event::Bulk { .. }));
    let start = position(&|event| {
        matches!(
            event,
            Event::Write {
                address: 0x0081,
                ..
            }
        )
    });
    let last_copy = events
        .iter()
        .rposition(|event| {
            matches!(
                event,
                Event::Write {
                    address: 0x1208,
                    ..
                }
            )
        })
        .unwrap();
    assert!(prepare < first_bulk);
    assert!(last_copy < start);
}

#[test]
fn a_checksum_the_chip_flags_fails_the_download_and_the_image_is_not_started() {
    let bytes = standard_image();
    let mut chip = Chip::new();
    chip.corrupt_checksum = true;
    let (registers, result) = run(chip, &bytes);
    assert_eq!(result, Err(Error::Checksum));
    assert!(
        !registers
            .bus
            .writes()
            .iter()
            .any(|(address, _)| *address == 0x0081)
    );
}

#[test]
fn a_packet_the_chip_never_marks_stored_is_reported_before_any_copy() {
    let bytes = standard_image();
    let mut chip = Chip::new();
    chip.drop_pages = true;
    let (registers, result) = run(chip, &bytes);
    assert_eq!(result, Err(Error::PageNotValid));
    assert!(
        !registers
            .bus
            .writes()
            .iter()
            .any(|(address, _)| *address == 0x1208)
    );
}

#[test]
fn tables_without_the_firmware_sections_are_refused_before_any_register_is_touched() {
    use super::rig::{container, write};
    let table = container(&[(Kind::Enable, vec![write(5, 1, 1)])]);
    let tables = Tables::parse(&table).unwrap();
    let bytes = standard_image();
    let image = Image::parse(&bytes).unwrap();
    let mut registers = Registers::new(Chip::new());
    assert_eq!(
        download(&mut registers, &tables, &image, ENDPOINT),
        Err(Error::MissingSection(Kind::FirmwarePrepare))
    );
    assert!(registers.bus.events.is_empty());
}
