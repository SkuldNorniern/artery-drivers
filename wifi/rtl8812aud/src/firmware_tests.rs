use std::collections::BTreeMap;
use std::vec::Vec;

use crate::fake::Device;
use crate::firmware::{self, Error, HEADER_BYTES};
use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

const MCUFW_CTRL: u16 = 0x0080;
const FIRMWARE_START: u16 = 0x1000;
const PAGE_BYTES: usize = 0x1000;

struct Board {
    device: Device,
    writes: Vec<(u16, Vec<u8>)>,
    enters: bool,
    reports: bool,
    boots: bool,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            device: Device::default(),
            writes: Vec::new(),
            enters: true,
            reports: true,
            boots: true,
        }
    }
}

impl Control for Board {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let address = u16::from_le_bytes([setup[2], setup[3]]);
        let count = self.device.control(setup, data)?;
        if setup[0] == 0xC0 && address == MCUFW_CTRL {
            if !self.enters {
                data[0] &= !0x01;
            }
            if !self.reports {
                data[0] &= !0x04;
            }
        }
        if setup[0] == 0x40 {
            self.writes.push((address, data.to_vec()));
            if address == MCUFW_CTRL && self.boots && data[0] & 0x02 != 0 {
                let stored = self.device.registers.get(&MCUFW_CTRL).copied().unwrap_or(0);
                self.device.registers.insert(MCUFW_CTRL, stored | 0xC0);
            }
        }
        Ok(count)
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, _: u32) {}
}

fn image(body: usize) -> Vec<u8> {
    let mut out = vec![0u8; HEADER_BYTES];
    out.extend((0..body).map(|index| (index * 7 % 251) as u8));
    out
}

fn pages_written(board: &Board) -> BTreeMap<(usize, usize), u8> {
    let mut page = 0usize;
    let mut bytes = BTreeMap::new();
    for (address, data) in &board.writes {
        if *address == MCUFW_CTRL && data.len() == 4 {
            let value = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            page = ((value >> 16) & 0b111) as usize;
        } else if *address >= FIRMWARE_START {
            let offset = usize::from(*address - FIRMWARE_START);
            for (index, byte) in data.iter().enumerate() {
                bytes.insert((page, offset + index), *byte);
            }
        }
    }
    bytes
}

#[test]
fn a_firmware_without_a_body_is_refused_before_the_bus() {
    let mut board = Board::default();
    let refused = firmware::download(&mut Registers::new(&mut board), &[0u8; HEADER_BYTES]);
    assert_eq!(refused, Err(Error::Image));
    assert!(board.writes.is_empty());
}

#[test]
fn every_byte_after_the_header_reaches_its_page() {
    let body = 2 * PAGE_BYTES + 100;
    let bytes = image(body);
    let mut board = Board::default();
    firmware::download(&mut Registers::new(&mut board), &bytes).expect("download");
    let written = pages_written(&board);
    for (index, expected) in bytes[HEADER_BYTES..].iter().enumerate() {
        let key = (index / PAGE_BYTES, index % PAGE_BYTES);
        assert_eq!(written.get(&key), Some(expected), "byte {index}");
    }
    assert_eq!(written.len(), body);
}

#[test]
fn a_firmware_needing_more_pages_than_the_device_addresses_is_refused() {
    let mut board = Board::default();
    let refused = firmware::download(&mut Registers::new(&mut board), &image(8 * PAGE_BYTES + 1));
    assert_eq!(refused, Err(Error::Image));
    assert!(board.writes.is_empty());
}

#[test]
fn a_cpu_that_never_enters_download_mode_fails_the_download() {
    let mut board = Board {
        enters: false,
        ..Board::default()
    };
    assert_eq!(
        firmware::download(&mut Registers::new(&mut board), &image(64)),
        Err(Error::Enable)
    );
}

#[test]
fn a_device_that_never_reports_its_checksum_fails_the_download() {
    let mut board = Board {
        reports: false,
        ..Board::default()
    };
    assert_eq!(
        firmware::download(&mut Registers::new(&mut board), &image(64)),
        Err(Error::Checksum)
    );
}

#[test]
fn a_firmware_the_device_does_not_boot_fails_validation() {
    let mut board = Board {
        boots: false,
        ..Board::default()
    };
    assert_eq!(
        firmware::download(&mut Registers::new(&mut board), &image(64)),
        Err(Error::Validate)
    );
}

#[test]
fn the_header_names_the_version_and_subversion_it_was_built_as() {
    let mut header = [0u8; HEADER_BYTES];
    header[4..6].copy_from_slice(&52u16.to_le_bytes());
    header[6] = 14;
    assert_eq!(firmware::header_version(&header), Some((52, 14)));
    assert_eq!(firmware::header_version(&header[..8]), None);
}
