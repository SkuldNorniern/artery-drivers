use crate::bringup::start;
use crate::fake::Device;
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
