use std::collections::BTreeMap;
use std::vec::Vec;

use usbgrant::bus::{Control, Fault};

const REQUEST_REGISTER: u8 = 0x05;
const REQUEST_GET_DESCRIPTOR: u8 = 0x06;
const REQUEST_GET_CONFIGURATION: u8 = 0x08;
const READ: u8 = 0xC0;
const WRITE: u8 = 0x40;
const DEVICE_TO_HOST: u8 = 0x80;

#[derive(Default)]
pub struct Device {
    pub configuration: Vec<u8>,
    pub registers: BTreeMap<u16, u8>,
    pub setups: Vec<[u8; 8]>,
}

impl Control for Device {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        self.setups.push(setup);
        let value = u16::from_le_bytes([setup[2], setup[3]]);
        let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
        if length != data.len() {
            return Err(Fault::Stalled);
        }
        match (setup[0], setup[1]) {
            (DEVICE_TO_HOST, REQUEST_GET_CONFIGURATION) => {
                data[0] = 1;
                Ok(1)
            }
            (DEVICE_TO_HOST, REQUEST_GET_DESCRIPTOR) if value >> 8 == 1 => {
                data.fill(0);
                data[17] = 1;
                Ok(data.len())
            }
            (DEVICE_TO_HOST, REQUEST_GET_DESCRIPTOR) if value >> 8 == 2 => {
                let count = data.len().min(self.configuration.len());
                data[..count].copy_from_slice(&self.configuration[..count]);
                Ok(count)
            }
            (READ, REQUEST_REGISTER) => {
                for (offset, byte) in data.iter_mut().enumerate() {
                    *byte = self
                        .registers
                        .get(&value.wrapping_add(offset as u16))
                        .copied()
                        .unwrap_or(0);
                }
                Ok(data.len())
            }
            (WRITE, REQUEST_REGISTER) => {
                for (offset, byte) in data.iter().enumerate() {
                    self.registers
                        .insert(value.wrapping_add(offset as u16), *byte);
                }
                Ok(data.len())
            }
            _ => Err(Fault::Stalled),
        }
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, _: u32) {}
}
