use std::collections::BTreeMap;
use usbgrant::bus::{Control, Fault, Pipe, Pipes};

const EFUSE_CTRL: usize = 0x0030;
const TDECTRL_VALID: usize = 0x020A;
const DDMA_SOURCE: usize = 0x1200;
const DDMA_CONTROL: usize = 0x1208;

pub const CONFIGURATION: [u8; 39] = [
    9, 2, 39, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 3, 0xFF, 0xFF, 0xFF, 0, 7, 5, 0x81, 2, 0x00, 0x02,
    0, 7, 5, 0x02, 2, 0x00, 0x02, 0, 7, 5, 0x03, 2, 0x00, 0x02, 0,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Write { address: u16, bytes: Vec<u8> },
    Bulk { endpoint: u8, bytes: Vec<u8> },
    Pause(u32),
}

pub struct Chip {
    pub registers: Vec<u8>,
    pub events: Vec<Event>,
    pub efuse: [u8; 512],
    pub memory: BTreeMap<u32, Vec<u8>>,
    pub corrupt_checksum: bool,
    pub drop_pages: bool,
    last_bulk: Vec<u8>,
}

impl Chip {
    pub fn new() -> Self {
        Self {
            registers: vec![0; 0x1_0000],
            events: Vec::new(),
            efuse: [0xFF; 512],
            memory: BTreeMap::new(),
            corrupt_checksum: false,
            drop_pages: false,
            last_bulk: Vec::new(),
        }
    }

    pub fn writes(&self) -> Vec<(u16, Vec<u8>)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Write { address, bytes } => Some((*address, bytes.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn bulks(&self) -> Vec<(u8, Vec<u8>)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Bulk { endpoint, bytes } => Some((*endpoint, bytes.clone())),
                _ => None,
            })
            .collect()
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.registers[at..at + 4].try_into().unwrap())
    }

    fn after_write(&mut self, address: u16, length: usize) {
        let (at, end) = (usize::from(address), usize::from(address) + length);
        let flag = EFUSE_CTRL + 3;
        if at <= flag && end > flag && self.registers[flag] & 0x80 == 0 {
            let low = usize::from(self.registers[EFUSE_CTRL + 1]);
            let high = usize::from(self.registers[EFUSE_CTRL + 2] & 3);
            self.registers[EFUSE_CTRL] = self.efuse.get(high << 8 | low).copied().unwrap_or(0xFF);
            self.registers[flag] |= 0x80;
        }
        if at == TDECTRL_VALID && self.registers[TDECTRL_VALID] & 1 != 0 {
            self.registers[TDECTRL_VALID] &= !1;
        }
        let control = self.word(DDMA_CONTROL);
        if at == DDMA_CONTROL && control & 1 << 31 != 0 {
            let source = self.word(DDMA_SOURCE);
            assert_eq!(source, 0x1878_0000 + 48);
            let destination = self.word(DDMA_SOURCE + 4);
            let size = (control & 0x3FFFF) as usize;
            let data = self.last_bulk[48..48 + size].to_vec();
            self.memory.insert(destination, data);
            let mut done = control & !(1 << 31);
            if self.corrupt_checksum {
                done |= 1 << 27;
            }
            self.registers[DDMA_CONTROL..DDMA_CONTROL + 4].copy_from_slice(&done.to_le_bytes());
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
                let at = usize::from(value);
                data[..length].copy_from_slice(&self.registers[at..at + length]);
                Ok(length)
            }
            (0x40, 0x05) => {
                let bytes = data[..length].to_vec();
                let at = usize::from(value);
                self.registers[at..at + length].copy_from_slice(&bytes);
                self.after_write(value, length);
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

impl Pipes for Chip {
    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault> {
        self.events.push(Event::Bulk {
            endpoint: pipe.address,
            bytes: data.to_vec(),
        });
        self.last_bulk = data.to_vec();
        if !self.drop_pages {
            self.registers[TDECTRL_VALID] |= 1;
        }
        Ok(())
    }

    fn submit_in(&mut self, _: Pipe, _: usize) -> Result<(), Fault> {
        Ok(())
    }

    fn collect_with(&mut self, _: Pipe, _: &mut dyn FnMut(&[u8])) -> Option<Result<usize, Fault>> {
        None
    }
}

impl Pipes for &mut Chip {
    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault> {
        (**self).send(pipe, data)
    }

    fn submit_in(&mut self, pipe: Pipe, length: usize) -> Result<(), Fault> {
        (**self).submit_in(pipe, length)
    }

    fn collect_with(
        &mut self,
        pipe: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>> {
        (**self).collect_with(pipe, deliver)
    }
}
