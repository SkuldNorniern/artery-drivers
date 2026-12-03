use crate::bringup::start;
use crate::eeprom::{BYTES, Eeprom};
use crate::fake::Device;
use crate::radio::Radio;
use crate::tx::Endpoints;
use crate::wmi::Wmi;
use std::vec;
use std::vec::Vec;

pub fn firmware_image(length: usize) -> Vec<u8> {
    vec![0xA5; length]
}

pub fn connected(device: &Device) -> Wmi<Device> {
    let (wmi, _, _) =
        start(device.clone(), &firmware_image(64)).expect("bring-up against the scripted device");
    wmi
}

pub fn management_frame(length: usize) -> Vec<u8> {
    let mut frame = vec![0u8; length];
    frame[0] = 0x80;
    frame
}

pub fn qos_data_frame(payload: &[u8], protected: bool) -> Vec<u8> {
    let mut frame = vec![0u8; 26];
    frame[0] = 0x88;
    frame[1] = 0x02 | if protected { 0x40 } else { 0 };
    frame[24] = 5;
    frame.extend_from_slice(payload);
    frame
}

pub const EEPROM_VERSION: u16 = 0xE00A;

pub fn eeprom_image(edit: impl FnOnce(&mut [u8; BYTES])) -> [u8; BYTES] {
    let mut bytes = [0u8; BYTES];
    bytes[0..2].copy_from_slice(&(BYTES as u16).to_le_bytes());
    bytes[4..6].copy_from_slice(&EEPROM_VERSION.to_le_bytes());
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

pub fn parsed_eeprom(edit: impl FnOnce(&mut [u8; BYTES])) -> Eeprom {
    Eeprom::parse(&words(&eeprom_image(edit))).expect("valid image")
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

pub fn settled_device() -> Device {
    let device = Device::new();
    {
        let mut state = device.state();
        state.clears.insert(0x9860, (0x3, 0));
        state.clears.insert(0x9920, (0x1_0000, 0));
    }
    device
}

pub fn ready_device() -> Device {
    let device = Device::new();
    let bytes = eeprom_image(|bytes| {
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

const RADIO_ENDPOINTS: Endpoints = Endpoints {
    management: 6,
    data: 9,
};

pub fn opened(device: &Device) -> Radio<Device> {
    let wmi = connected(device);
    Radio::open(wmi, RADIO_ENDPOINTS).expect("radio")
}
