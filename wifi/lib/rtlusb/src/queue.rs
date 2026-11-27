use wifiport::message::FRAME_MAX;

pub const DESCRIPTOR_MAX: usize = 48;
pub const UNIT_BYTES: usize = DESCRIPTOR_MAX + FRAME_MAX + 1;
pub const UNITS: usize = 8;

struct Unit {
    bytes: [u8; UNIT_BYTES],
    length: usize,
    endpoint: u8,
}

pub struct Queue {
    units: [Unit; UNITS],
    head: usize,
    count: usize,
    inflight: bool,
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

impl Queue {
    pub const fn new() -> Self {
        Self {
            units: [const {
                Unit {
                    bytes: [0; UNIT_BYTES],
                    length: 0,
                    endpoint: 0,
                }
            }; UNITS],
            head: 0,
            count: 0,
            inflight: false,
        }
    }

    pub fn push(&mut self, descriptor: &[u8], endpoint: (u8, u16), frame: &[u8]) -> bool {
        if self.count == UNITS || frame.len() > FRAME_MAX || descriptor.len() > DESCRIPTOR_MAX {
            return false;
        }
        let unit = &mut self.units[(self.head + self.count) % UNITS];
        let (head, body) = unit.bytes.split_at_mut(descriptor.len());
        head.copy_from_slice(descriptor);
        body[..frame.len()].copy_from_slice(frame);
        let length = descriptor.len() + frame.len();
        let (address, max_packet) = endpoint;
        unit.length = if max_packet != 0 && length.is_multiple_of(usize::from(max_packet)) {
            body[frame.len()] = 0;
            length + 1
        } else {
            length
        };
        unit.endpoint = address;
        self.count += 1;
        true
    }

    pub fn start(&mut self) -> Option<(u8, &[u8])> {
        if self.inflight || self.count == 0 {
            return None;
        }
        self.inflight = true;
        let unit = &self.units[self.head];
        Some((unit.endpoint, &unit.bytes[..unit.length]))
    }

    pub fn finish(&mut self) {
        if self.inflight {
            self.inflight = false;
            self.head = (self.head + 1) % UNITS;
            self.count -= 1;
        }
    }
}
