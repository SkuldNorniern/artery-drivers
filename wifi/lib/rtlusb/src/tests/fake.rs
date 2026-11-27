use usbgrant::bus::{Control, Fault};

pub const CONFIGURATION: [u8; 53] = [
    9, 2, 53, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 5, 0xFF, 0xFF, 0xFF, 0, 7, 5, 0x81, 2, 0x00, 0x02,
    0, 7, 5, 0x82, 3, 0x40, 0, 1, 7, 5, 0x02, 2, 0x00, 0x02, 0, 7, 5, 0x03, 2, 0x00, 0x02, 0, 7, 5,
    0x04, 2, 0x00, 0x02, 0,
];

const EFUSE_CTRL: usize = 0x0030;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Write { address: u16, bytes: Vec<u8> },
    Pause(u32),
}

pub struct Chip {
    pub registers: Vec<u8>,
    pub events: Vec<Event>,
    pub efuse: [u8; 256],
    pub fail_reads: bool,
}

impl Chip {
    pub fn new() -> Self {
        Self {
            registers: vec![0; 0x1_0000],
            events: Vec::new(),
            efuse: [0xFF; 256],
            fail_reads: false,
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

    fn latch_efuse(&mut self, address: u16, length: usize) {
        let flag = EFUSE_CTRL + 3;
        let at = usize::from(address);
        if at <= flag && at + length > flag && self.registers[flag] & 0x80 == 0 {
            let low = usize::from(self.registers[EFUSE_CTRL + 1]);
            let high = usize::from(self.registers[EFUSE_CTRL + 2] & 3);
            self.registers[EFUSE_CTRL] = self.efuse.get(high << 8 | low).copied().unwrap_or(0xFF);
            self.registers[flag] |= 0x80;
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
                    2 => &CONFIGURATION,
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
                data[..length].copy_from_slice(&self.registers[at..at + length]);
                Ok(length)
            }
            (0x40, 0x05) => {
                let bytes = data[..length].to_vec();
                let at = usize::from(value);
                self.registers[at..at + length].copy_from_slice(&bytes);
                self.latch_efuse(value, length);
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
