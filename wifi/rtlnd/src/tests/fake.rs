use crate::regs::{
    MCUFWDL, MCUFWDL_CHECKSUM, MCUFWDL_ENABLE, MCUFWDL_INIT_READY, MCUFWDL_PAGE, MCUFWDL_READY,
    SYS_FUNC_EN_CPU, SYS_FUNC_EN_HIGH,
};
use usbgrant::bus::{Control, Fault};

const EFUSE_CTRL: u16 = 0x0030;

pub const CONFIGURATION: [u8; 53] = [
    9, 2, 53, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 5, 0xFF, 0xFF, 0xFF, 0, 7, 5, 0x81, 2, 0x00, 0x02,
    0, 7, 5, 0x82, 3, 0x40, 0, 1, 7, 5, 0x02, 2, 0x00, 0x02, 0, 7, 5, 0x03, 2, 0x00, 0x02, 0, 7, 5,
    0x04, 2, 0x00, 0x02, 0,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Write { address: u16, bytes: Vec<u8> },
    Pause(u32),
}

pub struct Chip {
    pub registers: Vec<u8>,
    pub events: Vec<Event>,
    pub efuse: [u8; 256],
    pub expected_firmware: Vec<u8>,
    pub window: Vec<u8>,
    pub configuration: Vec<u8>,
    pub fail_reads: bool,
    pub stuck: Vec<u16>,
    pub refuse_start: bool,
    cpu_was_low: bool,
}

impl Chip {
    pub fn new() -> Self {
        Self {
            registers: vec![0; 0x1_0000],
            events: Vec::new(),
            efuse: [0xFF; 256],
            expected_firmware: Vec::new(),
            window: vec![0; 8 * 4096],
            configuration: CONFIGURATION.to_vec(),
            fail_reads: false,
            stuck: Vec::new(),
            refuse_start: false,
            cpu_was_low: false,
        }
    }

    pub fn writes(&self) -> Vec<(u16, Vec<u8>)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Write { address, bytes } => Some((*address, bytes.clone())),
                Event::Pause(_) => None,
            })
            .collect()
    }

    fn page(&self) -> usize {
        usize::from(self.registers[usize::from(MCUFWDL_PAGE)] & 7)
    }

    fn after_write(&mut self, address: u16, bytes: &[u8]) {
        let end = address + bytes.len() as u16;
        if (0x1000..0x2000).contains(&address) {
            let base = self.page() * 4096 + usize::from(address - 0x1000);
            self.window[base..base + bytes.len()].copy_from_slice(bytes);
        }
        if address <= EFUSE_CTRL + 3 && end > EFUSE_CTRL + 3 {
            let flag = &mut self.registers[usize::from(EFUSE_CTRL + 3)];
            if *flag & 0x80 == 0 {
                let low = usize::from(self.registers[usize::from(EFUSE_CTRL + 1)]);
                let high = usize::from(self.registers[usize::from(EFUSE_CTRL + 2)] & 3);
                let value = self.efuse.get(high << 8 | low).copied().unwrap_or(0xFF);
                self.registers[usize::from(EFUSE_CTRL)] = value;
                self.registers[usize::from(EFUSE_CTRL + 3)] |= 0x80;
            }
        }
        let control = usize::from(MCUFWDL);
        let cpu = usize::from(SYS_FUNC_EN_HIGH);
        if address <= MCUFWDL && end > MCUFWDL {
            let value = self.registers[control];
            if value & MCUFWDL_ENABLE == 0
                && self.window[..self.expected_firmware.len()] == self.expected_firmware[..]
                && !self.expected_firmware.is_empty()
                && value & MCUFWDL_READY == 0
                && value & MCUFWDL_INIT_READY == 0
            {
                self.registers[control] |= MCUFWDL_CHECKSUM;
            }
        }
        if address <= SYS_FUNC_EN_HIGH && end > SYS_FUNC_EN_HIGH {
            let high = self.registers[cpu];
            if high & SYS_FUNC_EN_CPU == 0 {
                self.cpu_was_low = true;
            } else if self.cpu_was_low {
                self.cpu_was_low = false;
                if !self.refuse_start && self.registers[control] & MCUFWDL_READY != 0 {
                    self.registers[control] |= MCUFWDL_INIT_READY;
                }
            }
        }
    }
}

impl Control for Chip {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let value = u16::from_le_bytes([setup[2], setup[3]]);
        let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
        match (setup[0], setup[1]) {
            (0x80, 0x08) => {
                data[0] = 1;
                Ok(1)
            }
            (0x80, 0x06) => {
                let mut device = [0u8; 18];
                device[17] = 1;
                let source: &[u8] = match setup[3] {
                    1 => &device,
                    2 => &self.configuration,
                    _ => return Err(Fault::Stalled),
                };
                let count = length.min(source.len()).min(data.len());
                data[..count].copy_from_slice(&source[..count]);
                Ok(count)
            }
            (0xC0, 0x05) => {
                if self.fail_reads {
                    return Err(Fault::Stalled);
                }
                let at = usize::from(value);
                if self.stuck.contains(&value) {
                    data[..length].fill(0);
                } else {
                    data[..length].copy_from_slice(&self.registers[at..at + length]);
                }
                Ok(length)
            }
            (0x40, 0x05) => {
                let bytes = data[..length].to_vec();
                let at = usize::from(value);
                self.registers[at..at + length].copy_from_slice(&bytes);
                self.after_write(value, &bytes);
                self.events.push(Event::Write {
                    address: value,
                    bytes,
                });
                Ok(length)
            }
            _ => Err(Fault::Stalled),
        }
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, microseconds: u32) {
        self.events.push(Event::Pause(microseconds));
    }
}

impl Control for &mut Chip {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        (**self).control(setup, data)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        (**self).set_alternate(interface, alternate)
    }

    fn pause(&mut self, microseconds: u32) {
        (**self).pause(microseconds);
    }
}
