use super::fake::{Chip, Event};
use super::rig::firmware_bytes;
use crate::firmware::{Error, HEADER_BYTES, Image, download};
use rtlusb::bus::{BLOCK_BYTES, Registers};

#[test]
fn an_image_reports_its_version_and_hands_over_the_payload_after_the_header() {
    let bytes = firmware_bytes(100);
    let image = Image::parse(&bytes).unwrap();
    assert_eq!(image.version, 0x14);
    assert_eq!(image.subversion, 2);
    assert_eq!(image.payload, &bytes[HEADER_BYTES..]);
}

#[test]
fn an_image_with_another_signature_or_no_payload_is_refused() {
    let mut other = firmware_bytes(100);
    other[1] = 0x92;
    assert_eq!(Image::parse(&other), Err(Error::Signature));
    assert_eq!(Image::parse(&firmware_bytes(0)), Err(Error::Short));
    assert_eq!(Image::parse(&[0x88; 8]), Err(Error::Short));
}

#[test]
fn every_payload_byte_lands_in_its_page_and_offset_in_blocks_within_the_transfer_limit() {
    let bytes = firmware_bytes(9000);
    let image = Image::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.expected_firmware = image.payload.to_vec();
    let mut registers = Registers::new(chip);
    download(&mut registers, &image).unwrap();
    let chip = &registers.bus;
    assert_eq!(&chip.window[..9000], image.payload);
    let mut pages = Vec::new();
    for event in &chip.events {
        if let Event::Write { address, bytes } = event {
            if *address >= 0x1000 && *address < 0x2000 {
                assert!(bytes.len() <= BLOCK_BYTES);
            }
            if *address == 0x0082 {
                pages.push(bytes[0] & 7);
            }
        }
    }
    assert_eq!(pages.iter().filter(|page| **page <= 2).count(), pages.len());
    assert!(
        pages
            .windows(2)
            .all(|pair| pair[0] <= pair[1] || pair[1] == 0)
    );
    assert!(pages.contains(&1) && pages.contains(&2));
}

#[test]
fn the_processor_is_reset_before_the_download_and_again_to_start_the_image() {
    let bytes = firmware_bytes(300);
    let image = Image::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.expected_firmware = image.payload.to_vec();
    let mut registers = Registers::new(chip);
    download(&mut registers, &image).unwrap();
    let toggles: Vec<u8> = registers
        .bus
        .writes()
        .into_iter()
        .filter(|(address, _)| *address == 0x0003)
        .map(|(_, bytes)| bytes[0] & 4)
        .collect();
    assert_eq!(toggles, [0, 4, 0, 4]);
}

#[test]
fn a_checksum_the_chip_does_not_confirm_fails_the_download_before_the_image_is_started() {
    let bytes = firmware_bytes(300);
    let image = Image::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.expected_firmware = vec![0; 300];
    let mut registers = Registers::new(chip);
    assert_eq!(download(&mut registers, &image), Err(Error::Checksum));
    assert_eq!(registers.bus.registers[0x0080] & 0x02, 0);
}

#[test]
fn an_image_that_never_signals_ready_is_reported_as_not_started() {
    let bytes = firmware_bytes(300);
    let image = Image::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.expected_firmware = image.payload.to_vec();
    chip.refuse_start = true;
    let mut registers = Registers::new(chip);
    assert_eq!(download(&mut registers, &image), Err(Error::NotStarted));
}

#[test]
fn a_bus_failure_during_download_is_reported_as_one() {
    let bytes = firmware_bytes(300);
    let image = Image::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.fail_reads = true;
    let mut registers = Registers::new(chip);
    assert_eq!(download(&mut registers, &image), Err(Error::Bus));
}
