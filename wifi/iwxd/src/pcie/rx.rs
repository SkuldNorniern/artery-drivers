use super::Hardware;
use super::plan::{Plan, RX_COMPLETION_BYTES, RX_DESCRIPTOR_BYTES};
use super::regs::RX_FREE_WIDX_TRIGGER;

pub const PACKET_MAX: usize = 2560;
pub const FRAME_INVALID: u32 = 0x5555_0000;
const FRAME_SIZE_MASK: u32 = 0x3fff;
const FRAME_ALIGN: u32 = 64;
const FRAME_HEADER: u32 = 8;
const BUFFER_ID_MASK: u16 = 0x0fff;
const INDEX_MASK: u16 = 0x0fff;
const COMPLETION_BUFFER_ID_AT: u32 = 4;
const WRITE_STEP: u32 = 8;
const RESPONSE_FAILED: u8 = 0x40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    BadBuffer(u16),
    BadFrame(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    pub command: u8,
    pub group: u8,
    pub sequence: u16,
    pub bytes: usize,
    pub failed: bool,
}

#[derive(Debug, Clone, Copy)]
struct Open {
    id: u16,
    offset: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Rx {
    plan: Plan,
    read: u32,
    write: u32,
    open: Option<Open>,
}

impl Rx {
    pub const fn new(plan: Plan) -> Self {
        Self {
            plan,
            read: 0,
            write: 0,
            open: None,
        }
    }

    fn posted(&self) -> u32 {
        self.plan.model.rx_entries - 8
    }

    pub fn post_all(&mut self, hw: &mut impl Hardware) {
        let posted = self.posted();
        for index in 0..posted {
            self.post(hw, index, index as u16 + 1);
        }
        self.write = posted;
    }

    pub fn restock(&self, hw: &mut impl Hardware) {
        hw.write32(RX_FREE_WIDX_TRIGGER, self.write % self.entries());
    }

    fn buffer_device(&self, id: u16) -> u64 {
        self.plan.rx_buffers.device + u64::from(self.buffer_offset(id))
    }

    fn buffer_offset(&self, id: u16) -> u32 {
        u32::from(id - 1) * self.plan.model.rx_buffer_bytes
    }

    fn entries(&self) -> u32 {
        self.plan.model.rx_entries
    }

    fn post(&self, hw: &mut impl Hardware, slot: u32, id: u16) {
        let mut descriptor = [0u8; RX_DESCRIPTOR_BYTES as usize];
        descriptor[..2].copy_from_slice(&id.to_le_bytes());
        descriptor[8..].copy_from_slice(&self.buffer_device(id).to_le_bytes());
        self.plan.rx_ring.write(
            hw,
            (slot % self.entries()) * RX_DESCRIPTOR_BYTES,
            &descriptor,
        );
        self.plan
            .rx_buffers
            .write(hw, self.buffer_offset(id), &FRAME_INVALID.to_le_bytes());
    }

    fn recycle(&mut self, hw: &mut impl Hardware, id: u16) {
        self.post(hw, self.write, id);
        self.write += 1;
        if self.write.is_multiple_of(WRITE_STEP) {
            hw.write32(RX_FREE_WIDX_TRIGGER, self.write % self.entries());
        }
    }

    fn open_next(&mut self, hw: &mut impl Hardware) -> Result<bool, Error> {
        let mut closed = [0u8; 2];
        self.plan.rx_status.read(hw, 0, &mut closed);
        let closed = u32::from(u16::from_le_bytes(closed) & INDEX_MASK) % self.entries();
        if closed == self.read {
            return Ok(false);
        }
        let mut id = [0u8; 2];
        self.plan.rx_used.read(
            hw,
            self.read * RX_COMPLETION_BYTES + COMPLETION_BUFFER_ID_AT,
            &mut id,
        );
        let id = u16::from_le_bytes(id) & BUFFER_ID_MASK;
        self.read = (self.read + 1) % self.entries();
        if id == 0 || u32::from(id) > self.entries() {
            return Err(Error::BadBuffer(id));
        }
        self.open = Some(Open { id, offset: 0 });
        Ok(true)
    }

    pub fn poll(
        &mut self,
        hw: &mut impl Hardware,
        out: &mut [u8; PACKET_MAX],
    ) -> Result<Option<Packet>, Error> {
        for _ in 0..self.entries() * 2 {
            let Some(open) = self.open else {
                if !self.open_next(hw)? {
                    return Ok(None);
                }
                continue;
            };
            let base = self.buffer_offset(open.id) + open.offset;
            let mut head = [0u8; FRAME_HEADER as usize];
            let room = self.plan.model.rx_buffer_bytes - open.offset;
            if room >= FRAME_HEADER {
                self.plan.rx_buffers.read(hw, base, &mut head);
            }
            let word = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let size = word & FRAME_SIZE_MASK;
            if room < FRAME_HEADER || word == FRAME_INVALID || size < FRAME_HEADER - 4 {
                self.open = None;
                self.recycle(hw, open.id);
                continue;
            }
            let frame = size + 4;
            if frame > room {
                self.open = None;
                self.recycle(hw, open.id);
                return Err(Error::BadFrame(word));
            }
            let length = (size - (FRAME_HEADER - 4)) as usize;
            if length > PACKET_MAX {
                self.open = Some(Open {
                    offset: open.offset + frame.next_multiple_of(FRAME_ALIGN),
                    ..open
                });
                return Err(Error::BadFrame(word));
            }
            self.plan
                .rx_buffers
                .read(hw, base + FRAME_HEADER, &mut out[..length]);
            self.open = Some(Open {
                offset: open.offset + frame.next_multiple_of(FRAME_ALIGN),
                ..open
            });
            return Ok(Some(Packet {
                command: head[4],
                group: head[5] & !RESPONSE_FAILED,
                sequence: u16::from_le_bytes([head[6], head[7]]),
                bytes: length,
                failed: head[5] & RESPONSE_FAILED != 0,
            }));
        }
        Ok(None)
    }
}
