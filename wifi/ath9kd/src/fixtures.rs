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
