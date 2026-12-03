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

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTOR: [u8; 32] = [0xA5; 32];

    #[test]
    fn transmit_units_leave_in_push_order_one_at_a_time_and_a_full_queue_refuses() {
        let mut queue = Queue::new();
        for index in 0..UNITS {
            assert!(queue.push(&DESCRIPTOR, (2, 512), &[index as u8; 30]));
        }
        assert!(!queue.push(&DESCRIPTOR, (2, 512), &[0; 30]));
        for index in 0..UNITS {
            let (endpoint, bytes) = queue.start().unwrap();
            assert_eq!(endpoint, 2);
            assert_eq!(bytes[..32], DESCRIPTOR);
            assert_eq!(bytes[32], index as u8);
            assert!(queue.start().is_none());
            queue.finish();
        }
        assert!(queue.start().is_none());
    }

    #[test]
    fn unit_ending_on_a_packet_boundary_carries_one_extra_byte() {
        let mut queue = Queue::new();
        let frame = vec![7u8; 512 - 32];
        assert!(queue.push(&DESCRIPTOR, (3, 512), &frame));
        let (endpoint, bytes) = queue.start().unwrap();
        assert_eq!(endpoint, 3);
        assert_eq!(bytes.len(), 513);
        queue.finish();
        assert!(queue.push(&DESCRIPTOR, (3, 512), &frame[..frame.len() - 1]));
        assert_eq!(queue.start().unwrap().1.len(), 511);
    }

    #[test]
    fn frame_above_the_802_11_limit_or_descriptor_above_its_limit_is_refused() {
        let mut queue = Queue::new();
        assert!(!queue.push(&DESCRIPTOR, (2, 512), &[0; 2353]));
        assert!(!queue.push(&[0; DESCRIPTOR_MAX + 1], (2, 512), &[0; 10]));
        assert!(queue.push(&[0; DESCRIPTOR_MAX], (2, 512), &[0; 2352]));
    }
}
