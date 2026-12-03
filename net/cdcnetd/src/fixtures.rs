extern crate std;

use crate::descriptor::{Endpoint, Function, Kind};
use crate::ncm;
use std::{vec, vec::Vec};

pub const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

pub fn configuration(subclass: u8, value: u8) -> Vec<u8> {
    let mut bytes = vec![9, 2, 0, 0, 2, value, 0, 0x80, 50];
    bytes.extend([9, 4, 0, 0, 1, 2, subclass, 0, 0]);
    bytes.extend([5, 0x24, 0x00, 0x10, 0x01]);
    bytes.extend([5, 0x24, 0x06, 0, 1]);
    bytes.extend([13, 0x24, 0x0F, 4, 0, 0, 0, 0, 0xEA, 0x05, 0, 0, 0]);
    bytes.extend([7, 5, 0x81, 3, 16, 0, 11]);
    bytes.extend([9, 4, 1, 0, 0, 0x0A, 0, 0, 0]);
    bytes.extend([9, 4, 1, 1, 2, 0x0A, 0, 0, 0]);
    bytes.extend([7, 5, 0x82, 2, 0, 2, 0]);
    bytes.extend([7, 5, 0x03, 2, 0, 2, 0]);
    let total = bytes.len() as u16;
    bytes[2..4].copy_from_slice(&total.to_le_bytes());
    bytes
}

pub fn mac_string() -> Vec<u8> {
    let mut bytes = vec![26, 3];
    for digit in "525400123456".bytes() {
        bytes.extend([digit, 0]);
    }
    bytes
}

pub fn function(kind: Kind) -> Function {
    Function {
        kind,
        control: 0,
        data: 1,
        data_alternate: 1,
        notify: Some(Endpoint {
            address: 0x81,
            max_packet: 16,
        }),
        bulk_in: Endpoint {
            address: 0x82,
            max_packet: 512,
        },
        bulk_out: Endpoint {
            address: 0x03,
            max_packet: 512,
        },
        mac_string: 4,
    }
}

pub fn parameters() -> Vec<u8> {
    let mut bytes = vec![0u8; 28];
    bytes[0] = 28;
    bytes[4..8].copy_from_slice(&16384u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&8192u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&4u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&2u16.to_le_bytes());
    bytes[24..26].copy_from_slice(&4u16.to_le_bytes());
    bytes
}

pub fn limits() -> ncm::Parameters {
    ncm::parameters(&parameters()).unwrap()
}
