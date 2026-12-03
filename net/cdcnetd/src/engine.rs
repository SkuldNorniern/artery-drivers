use crate::descriptor::{Function, Kind};
use crate::ncm::{self, Ntb};
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;

pub const NOTIFY_BYTES: usize = 16;
const NOTIFICATION_REQUEST_TYPE: u8 = 0xA1;
const NETWORK_CONNECTION: u8 = 0x00;
const CONNECTION_SPEED_CHANGE: u8 = 0x2A;
const SLOTS_MAX: usize = 32;
const FIFO_DEPTH: usize = SLOTS_MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Notify,
    Receive,
    Transmit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Buffer {
    Pool,
    Scratch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Interrupt {
        length: usize,
    },
    Region {
        buffer: Buffer,
        offset: usize,
        length: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub lane: Lane,
    pub endpoint: u8,
    pub transfer: Transfer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome<'a> {
    Moved(usize),
    Notification(&'a [u8]),
    Failed,
}

pub struct Memory<'a> {
    pub pool: &'a mut [u8],
    pub scratch: &'a mut [u8],
}

#[derive(Clone, Copy)]
struct Fifo<T: Copy> {
    items: [Option<T>; FIFO_DEPTH],
    head: usize,
    len: usize,
}

impl<T: Copy> Fifo<T> {
    const fn new() -> Self {
        Self {
            items: [None; FIFO_DEPTH],
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, item: T) -> bool {
        if self.len == FIFO_DEPTH {
            return false;
        }
        self.items[(self.head + self.len) % FIFO_DEPTH] = Some(item);
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let item = self.items[self.head].take();
        self.head = (self.head + 1) % FIFO_DEPTH;
        self.len -= 1;
        item
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Data,
    Terminate,
    Terminating,
}

#[derive(Clone, Copy)]
struct Sending {
    slot: SlotRef,
    length: usize,
    stage: Stage,
}

#[derive(Clone, Copy)]
struct Draining {
    ntb: Ntb,
    next: usize,
}

pub struct Engine {
    function: Function,
    layout: Layout,
    limits: Option<ncm::Parameters>,
    in_size: usize,
    generation: [u32; SLOTS_MAX],
    free: u32,
    receiving: Option<u32>,
    receive_armed: bool,
    draining: Option<Draining>,
    received: Fifo<Frame>,
    queued: Fifo<Frame>,
    sending: Option<Sending>,
    sent: Fifo<SlotRef>,
    notify_armed: bool,
    sequence: u16,
    up: bool,
    megabits: u32,
    reported: bool,
}

impl Engine {
    pub fn new(
        function: Function,
        layout: Layout,
        limits: Option<ncm::Parameters>,
        in_size: usize,
    ) -> Self {
        let slots = layout.receive_slots.min(SLOTS_MAX as u32);
        Self {
            function,
            layout,
            limits,
            in_size,
            generation: [1; SLOTS_MAX],
            free: if slots >= 32 {
                u32::MAX
            } else {
                (1 << slots) - 1
            },
            receiving: None,
            receive_armed: false,
            draining: None,
            received: Fifo::new(),
            queued: Fifo::new(),
            sending: None,
            sent: Fifo::new(),
            notify_armed: false,
            sequence: 0,
            up: true,
            megabits: 0,
            reported: true,
        }
    }

    pub fn link_up(&self) -> bool {
        self.up
    }

    pub fn megabits(&self) -> u32 {
        self.megabits
    }

    pub fn link_changed(&mut self) -> Option<bool> {
        (self.up != self.reported).then(|| {
            self.reported = self.up;
            self.up
        })
    }

    pub fn repost(&mut self, slot: SlotRef) -> bool {
        if slot.slot >= self.layout.receive_slots.min(SLOTS_MAX as u32) {
            return false;
        }
        self.generation[slot.slot as usize] = slot.generation;
        self.free |= 1 << slot.slot;
        true
    }

    pub fn transmit(&mut self, frame: Frame) -> bool {
        let slot = frame.slot.slot;
        if slot < self.layout.receive_slots
            || slot >= self.layout.slots()
            || u32::from(frame.length) > self.layout.slot_bytes
            || frame.length == 0
        {
            return false;
        }
        self.queued.push(frame)
    }

    pub fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        let mut count = 0;
        while count < out.len()
            && let Some(slot) = self.sent.pop()
        {
            out[count] = slot;
            count += 1;
        }
        count
    }

    pub fn reap_received(&mut self, memory: &mut Memory<'_>, out: &mut [Frame]) -> usize {
        let mut count = 0;
        while count < out.len() {
            if let Some(frame) = self.received.pop() {
                out[count] = frame;
                count += 1;
                continue;
            }
            if !self.drain_one(memory) {
                break;
            }
        }
        count
    }

    fn take_free(&mut self) -> Option<u32> {
        if self.free == 0 {
            return None;
        }
        let slot = self.free.trailing_zeros();
        self.free &= !(1 << slot);
        Some(slot)
    }

    fn drain_one(&mut self, memory: &mut Memory<'_>) -> bool {
        let Some(mut draining) = self.draining else {
            return false;
        };
        let Some(slot) = self.take_free() else {
            return false;
        };
        let Some((offset, length)) = draining.ntb.datagram(memory.scratch, draining.next) else {
            self.free |= 1 << slot;
            self.draining = None;
            return false;
        };
        let start = slot as usize * self.layout.slot_bytes as usize;
        let room = self.layout.slot_bytes as usize;
        draining.next += 1;
        let more = draining
            .ntb
            .datagram(memory.scratch, draining.next)
            .is_some();
        self.draining = more.then_some(draining);
        if length > room || start + length > memory.pool.len() {
            self.free |= 1 << slot;
            return true;
        }
        memory.pool[start..start + length]
            .copy_from_slice(&memory.scratch[offset..offset + length]);
        self.received.push(Frame {
            slot: SlotRef {
                slot,
                generation: self.generation[slot as usize],
            },
            length: length as u16,
        });
        true
    }

    pub fn next_request(&mut self, memory: &mut Memory<'_>) -> Option<Request> {
        if !self.notify_armed
            && let Some(notify) = self.function.notify
        {
            self.notify_armed = true;
            return Some(Request {
                lane: Lane::Notify,
                endpoint: notify.address,
                transfer: Transfer::Interrupt {
                    length: NOTIFY_BYTES,
                },
            });
        }
        if !self.receive_armed
            && let Some(request) = self.receive_request()
        {
            self.receive_armed = true;
            return Some(request);
        }
        match self.sending {
            None => self.transmit_request(memory),
            Some(sending) if sending.stage == Stage::Terminate => {
                self.sending = Some(Sending {
                    stage: Stage::Terminating,
                    ..sending
                });
                Some(Request {
                    lane: Lane::Transmit,
                    endpoint: self.function.bulk_out.address,
                    transfer: Transfer::Region {
                        buffer: Buffer::Pool,
                        offset: 0,
                        length: 0,
                    },
                })
            }
            Some(_) => None,
        }
    }

    fn receive_request(&mut self) -> Option<Request> {
        let endpoint = self.function.bulk_in.address;
        match self.function.kind {
            Kind::Ecm => {
                let slot = self.take_free()?;
                self.receiving = Some(slot);
                Some(Request {
                    lane: Lane::Receive,
                    endpoint,
                    transfer: Transfer::Region {
                        buffer: Buffer::Pool,
                        offset: slot as usize * self.layout.slot_bytes as usize,
                        length: self.layout.slot_bytes as usize,
                    },
                })
            }
            Kind::Ncm => {
                if self.draining.is_some() {
                    return None;
                }
                Some(Request {
                    lane: Lane::Receive,
                    endpoint,
                    transfer: Transfer::Region {
                        buffer: Buffer::Scratch,
                        offset: 0,
                        length: self.in_size,
                    },
                })
            }
        }
    }

    fn transmit_request(&mut self, memory: &mut Memory<'_>) -> Option<Request> {
        let frame = self.queued.pop()?;
        let endpoint = self.function.bulk_out.address;
        let length = usize::from(frame.length);
        let offset = frame.slot.slot as usize * self.layout.slot_bytes as usize;
        let transfer = match self.function.kind {
            Kind::Ecm => Transfer::Region {
                buffer: Buffer::Pool,
                offset,
                length,
            },
            Kind::Ncm => {
                let limits = self.limits.as_ref()?;
                let datagram = memory.pool.get(offset..offset + length)?;
                self.sequence = self.sequence.wrapping_add(1);
                let start = self.in_size;
                let built = memory
                    .scratch
                    .get_mut(start..)
                    .and_then(|room| ncm::build(room, self.sequence, datagram, limits));
                let Some(built) = built else {
                    self.sent.push(frame.slot);
                    return None;
                };
                let padded = if built % usize::from(self.function.bulk_out.max_packet.max(1)) == 0 {
                    memory.scratch[start + built] = 0;
                    built + 1
                } else {
                    built
                };
                Transfer::Region {
                    buffer: Buffer::Scratch,
                    offset: start,
                    length: padded,
                }
            }
        };
        self.sending = Some(Sending {
            slot: frame.slot,
            length: match transfer {
                Transfer::Region { length, .. } => length,
                Transfer::Interrupt { .. } => 0,
            },
            stage: Stage::Data,
        });
        Some(Request {
            lane: Lane::Transmit,
            endpoint,
            transfer,
        })
    }

    pub fn finished(&mut self, lane: Lane, outcome: Outcome<'_>, memory: &mut Memory<'_>) {
        match lane {
            Lane::Notify => self.notified(outcome),
            Lane::Receive => self.received_transfer(outcome, memory),
            Lane::Transmit => self.sent_transfer(outcome),
        }
    }

    fn notified(&mut self, outcome: Outcome<'_>) {
        self.notify_armed = false;
        let Outcome::Notification(bytes) = outcome else {
            return;
        };
        if bytes.len() < 8 || bytes[0] != NOTIFICATION_REQUEST_TYPE {
            return;
        }
        match bytes[1] {
            NETWORK_CONNECTION => self.up = u16::from_le_bytes([bytes[2], bytes[3]]) != 0,
            CONNECTION_SPEED_CHANGE if bytes.len() >= 16 => {
                let downlink = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
                self.megabits = downlink / 1_000_000;
            }
            _ => {}
        }
    }

    fn received_transfer(&mut self, outcome: Outcome<'_>, memory: &mut Memory<'_>) {
        self.receive_armed = false;
        let bytes = match outcome {
            Outcome::Moved(bytes) => Some(bytes),
            _ => None,
        };
        match self.function.kind {
            Kind::Ecm => {
                let Some(slot) = self.receiving.take() else {
                    return;
                };
                match bytes {
                    Some(length) if length != 0 && length <= usize::from(u16::MAX) => {
                        self.received.push(Frame {
                            slot: SlotRef {
                                slot,
                                generation: self.generation[slot as usize],
                            },
                            length: length as u16,
                        });
                    }
                    _ => self.free |= 1 << slot,
                }
            }
            Kind::Ncm => {
                let Some(length) = bytes else {
                    return;
                };
                let block = memory
                    .scratch
                    .get(..length)
                    .and_then(|ntb| Ntb::parse(ntb).ok());
                self.draining = block.map(|ntb| Draining { ntb, next: 0 });
            }
        }
    }

    fn sent_transfer(&mut self, outcome: Outcome<'_>) {
        let Some(mut sending) = self.sending.take() else {
            return;
        };
        let moved = matches!(outcome, Outcome::Moved(_));
        let terminate = moved
            && sending.stage == Stage::Data
            && self.function.kind == Kind::Ecm
            && sending.length % usize::from(self.function.bulk_out.max_packet.max(1)) == 0;
        if terminate {
            sending.stage = Stage::Terminate;
            self.sending = Some(sending);
            return;
        }
        self.sent.push(sending.slot);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::fixtures::{function, limits};
    use std::{vec, vec::Vec};

    const LAYOUT: Layout = Layout {
        receive_slots: 4,
        transmit_slots: 4,
        slot_bytes: 2048,
    };

    struct Rig {
        pool: Vec<u8>,
        scratch: Vec<u8>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                pool: vec![0; LAYOUT.bytes() as usize],
                scratch: vec![0; 8192],
            }
        }

        fn memory(&mut self) -> Memory<'_> {
            Memory {
                pool: &mut self.pool,
                scratch: &mut self.scratch,
            }
        }
    }

    fn region(request: Request) -> (Lane, u8, Buffer, usize, usize) {
        match request.transfer {
            Transfer::Region {
                buffer,
                offset,
                length,
            } => (request.lane, request.endpoint, buffer, offset, length),
            Transfer::Interrupt { .. } => panic!("not a region transfer"),
        }
    }

    fn started(kind: Kind) -> (Engine, Rig) {
        let limits = (kind == Kind::Ncm).then(limits);
        let mut engine = Engine::new(function(kind), LAYOUT, limits, 4096);
        let mut rig = Rig::new();
        let first = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(first.lane, Lane::Notify);
        (engine, rig)
    }

    #[test]
    fn a_received_frame_is_reported_from_the_slot_the_device_was_given() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        let request = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(
            region(request),
            (Lane::Receive, 0x82, Buffer::Pool, 0, 2048)
        );
        engine.finished(Lane::Receive, Outcome::Moved(98), &mut rig.memory());
        let mut frames = [Frame {
            slot: SlotRef {
                slot: 0,
                generation: 0,
            },
            length: 0,
        }; 4];
        assert_eq!(engine.reap_received(&mut rig.memory(), &mut frames), 1);
        assert_eq!((frames[0].slot.slot, frames[0].length), (0, 98));
    }

    #[test]
    fn a_receive_slot_is_reused_only_after_it_is_returned() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        for expected in 0..4 {
            let request = engine.next_request(&mut rig.memory()).unwrap();
            assert_eq!(region(request).3, expected * 2048);
            engine.finished(Lane::Receive, Outcome::Moved(60), &mut rig.memory());
        }
        assert!(engine.next_request(&mut rig.memory()).is_none());
        assert!(engine.repost(SlotRef {
            slot: 2,
            generation: 9
        }));
        let request = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(region(request).3, 2 * 2048);
        engine.finished(Lane::Receive, Outcome::Moved(60), &mut rig.memory());
        let mut frames = [Frame {
            slot: SlotRef {
                slot: 0,
                generation: 0,
            },
            length: 0,
        }; 8];
        let count = engine.reap_received(&mut rig.memory(), &mut frames);
        assert_eq!(frames[count - 1].slot.generation, 9);
    }

    #[test]
    fn a_failed_receive_keeps_its_slot_for_the_next_receive() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        let request = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(region(request).3, 0);
        engine.finished(Lane::Receive, Outcome::Failed, &mut rig.memory());
        let again = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(region(again).3, 0);
    }

    fn next_transmit(engine: &mut Engine, rig: &mut Rig) -> Request {
        for _ in 0..8 {
            let request = engine.next_request(&mut rig.memory()).unwrap();
            if request.lane == Lane::Transmit {
                return request;
            }
        }
        panic!("no transmit request");
    }

    fn transmit_frame(engine: &mut Engine, slot: u32, length: u16) {
        assert!(engine.transmit(Frame {
            slot: SlotRef {
                slot,
                generation: 3
            },
            length
        }));
    }

    #[test]
    fn a_transmit_reads_its_frame_in_place_from_the_pool_slot() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        transmit_frame(&mut engine, 5, 100);
        let request = next_transmit(&mut engine, &mut rig);
        assert_eq!(
            region(request),
            (Lane::Transmit, 0x03, Buffer::Pool, 5 * 2048, 100)
        );
        engine.finished(Lane::Transmit, Outcome::Moved(100), &mut rig.memory());
        let mut done = [SlotRef {
            slot: 0,
            generation: 0,
        }; 4];
        assert_eq!(engine.reap_transmitted(&mut done), 1);
        assert_eq!((done[0].slot, done[0].generation), (5, 3));
    }

    #[test]
    fn a_frame_that_fills_its_last_packet_is_ended_by_a_zero_length_transfer() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        transmit_frame(&mut engine, 4, 1024);
        let first = next_transmit(&mut engine, &mut rig);
        assert_eq!(region(first).4, 1024);
        engine.finished(Lane::Transmit, Outcome::Moved(1024), &mut rig.memory());
        let second = next_transmit(&mut engine, &mut rig);
        assert_eq!(region(second).4, 0);
        engine.finished(Lane::Transmit, Outcome::Moved(0), &mut rig.memory());
        let mut done = [SlotRef {
            slot: 0,
            generation: 0,
        }; 4];
        assert_eq!(engine.reap_transmitted(&mut done), 1);
    }

    #[test]
    fn a_failed_send_still_returns_the_slot_to_its_owner() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        transmit_frame(&mut engine, 6, 64);
        let _ = next_transmit(&mut engine, &mut rig);
        engine.finished(Lane::Transmit, Outcome::Failed, &mut rig.memory());
        let mut done = [SlotRef {
            slot: 0,
            generation: 0,
        }; 4];
        assert_eq!(engine.reap_transmitted(&mut done), 1);
        assert_eq!(done[0].slot, 6);
    }

    #[test]
    fn a_frame_naming_a_receive_slot_or_an_oversized_or_empty_length_is_refused() {
        let (mut engine, _rig) = started(Kind::Ecm);
        let slot = |slot| SlotRef {
            slot,
            generation: 1,
        };
        assert!(!engine.transmit(Frame {
            slot: slot(1),
            length: 60
        }));
        assert!(!engine.transmit(Frame {
            slot: slot(5),
            length: 4096
        }));
        assert!(!engine.transmit(Frame {
            slot: slot(5),
            length: 0
        }));
    }

    #[test]
    fn a_network_connection_notification_moves_link_state_and_is_reported_once() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        assert!(engine.link_up());
        let down = [0xA1, 0x00, 0, 0, 0, 0, 0, 0];
        engine.finished(
            Lane::Notify,
            Outcome::Notification(&down),
            &mut rig.memory(),
        );
        assert!(!engine.link_up());
        assert_eq!(engine.link_changed(), Some(false));
        assert_eq!(engine.link_changed(), None);
        let up = [0xA1, 0x00, 1, 0, 0, 0, 0, 0];
        engine.finished(Lane::Notify, Outcome::Notification(&up), &mut rig.memory());
        assert_eq!(engine.link_changed(), Some(true));
    }

    #[test]
    fn a_connection_speed_change_sets_megabits_from_the_downstream_rate() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        let mut speed = [0u8; 16];
        speed[0] = 0xA1;
        speed[1] = 0x2A;
        speed[8..12].copy_from_slice(&1_000_000_000u32.to_le_bytes());
        engine.finished(
            Lane::Notify,
            Outcome::Notification(&speed),
            &mut rig.memory(),
        );
        assert_eq!(engine.megabits(), 1000);
    }

    #[test]
    fn the_notification_endpoint_is_read_again_after_each_notification() {
        let (mut engine, mut rig) = started(Kind::Ecm);
        engine.finished(
            Lane::Notify,
            Outcome::Notification(&[0xA1, 0x00, 1, 0, 0, 0, 0, 0]),
            &mut rig.memory(),
        );
        let mut lanes = Vec::new();
        while let Some(request) = engine.next_request(&mut rig.memory()) {
            lanes.push(request.lane);
            if request.lane == Lane::Receive {
                break;
            }
        }
        assert_eq!(lanes, vec![Lane::Notify, Lane::Receive]);
    }

    #[test]
    fn an_ncm_block_is_unpacked_into_one_receive_slot_per_datagram() {
        let (mut engine, mut rig) = started(Kind::Ncm);
        let request = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(
            region(request),
            (Lane::Receive, 0x82, Buffer::Scratch, 0, 4096)
        );
        let first: Vec<u8> = (0..70).collect();
        let second: Vec<u8> = (100..160).collect();
        let mut block = vec![0u8; 256];
        block[..4].copy_from_slice(b"NCMH");
        block[4..6].copy_from_slice(&12u16.to_le_bytes());
        block[8..10].copy_from_slice(&200u16.to_le_bytes());
        block[10..12].copy_from_slice(&160u16.to_le_bytes());
        block[16..16 + 70].copy_from_slice(&first);
        block[88..88 + 60].copy_from_slice(&second);
        block[160..164].copy_from_slice(b"NCM0");
        block[164..166].copy_from_slice(&24u16.to_le_bytes());
        for (at, (offset, length)) in [(168, (16u16, 70u16)), (172, (88, 60))] {
            block[at..at + 2].copy_from_slice(&offset.to_le_bytes());
            block[at + 2..at + 4].copy_from_slice(&length.to_le_bytes());
        }
        rig.scratch[..200].copy_from_slice(&block[..200]);
        engine.finished(Lane::Receive, Outcome::Moved(200), &mut rig.memory());
        let mut frames = [Frame {
            slot: SlotRef {
                slot: 0,
                generation: 0,
            },
            length: 0,
        }; 4];
        assert_eq!(engine.reap_received(&mut rig.memory(), &mut frames), 2);
        assert_eq!((frames[0].slot.slot, frames[0].length), (0, 70));
        assert_eq!((frames[1].slot.slot, frames[1].length), (1, 60));
        assert_eq!(&rig.pool[..70], first.as_slice());
        assert_eq!(&rig.pool[2048..2048 + 60], second.as_slice());
    }

    #[test]
    fn an_ncm_send_wraps_the_pool_frame_in_a_block_in_the_scratch_area() {
        let (mut engine, mut rig) = started(Kind::Ncm);
        let datagram: Vec<u8> = (0..90).collect();
        rig.pool[4 * 2048..4 * 2048 + 90].copy_from_slice(&datagram);
        transmit_frame(&mut engine, 4, 90);
        let request = next_transmit(&mut engine, &mut rig);
        let (_, endpoint, buffer, offset, length) = region(request);
        assert_eq!((endpoint, buffer, offset), (0x03, Buffer::Scratch, 4096));
        let block = &rig.scratch[offset..offset + length];
        let ntb = Ntb::parse(block).unwrap();
        let (at, size) = ntb.datagram(block, 0).unwrap();
        assert_eq!(&block[at..at + size], datagram.as_slice());
    }
}
