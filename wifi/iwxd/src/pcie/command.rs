use super::boot::{Running, pump};
use super::interrupt::Interrupts;
use super::model::{MAX_CMD_BUFFER_BYTES, MAX_CMD_ENTRIES, MAX_TFD_BYTES};
use super::plan::Plan;
use super::regs::TX_WRPTR;
use super::rx::{PACKET_MAX, Packet, Rx};
use super::{Error, Hardware};

pub const FIRST_TB_BYTES: usize = 20;
pub const HEADER_BYTES: usize = 8;
const UNSOLICITED: u16 = 0x8000;
const QUEUE_SHIFT: u32 = 8;
const QUEUE_MASK: u16 = 0x1f;
const INDEX_MASK: u16 = 0xff;
const TB_AT: usize = 2;
const TB_BYTES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command<'a> {
    pub group: u8,
    pub opcode: u8,
    pub version: u8,
    pub payload: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Incoming {
    pub ticket: Option<Ticket>,
    pub packet: Packet,
}

#[derive(Debug)]
pub struct Host {
    plan: Plan,
    rx: Rx,
    interrupts: Interrupts,
    pending: [Option<(u8, u8)>; MAX_CMD_ENTRIES as usize],
    write: u32,
    read: u32,
}

impl Host {
    pub fn new(running: Running) -> Self {
        Self {
            plan: running.plan,
            rx: running.rx,
            interrupts: running.interrupts,
            pending: [None; MAX_CMD_ENTRIES as usize],
            write: 0,
            read: 0,
        }
    }

    pub fn payload_max(&self) -> usize {
        (self.plan.model.cmd_buffer_bytes - HEADER_BYTES as u32) as usize
    }

    fn entries(&self) -> u32 {
        self.plan.model.cmd_entries
    }

    pub fn in_flight(&self) -> u32 {
        (self.write + self.entries() - self.read) % self.entries()
    }

    pub fn send(&mut self, hw: &mut impl Hardware, command: &Command<'_>) -> Result<Ticket, Error> {
        if command.payload.len() > self.payload_max() {
            return Err(Error::TooLarge);
        }
        if self.in_flight() >= self.entries() - 1 {
            return Err(Error::QueueFull);
        }
        let index = self.write;
        let total = HEADER_BYTES + command.payload.len();
        let mut bytes = [0u8; MAX_CMD_BUFFER_BYTES];
        bytes[0] = command.opcode;
        bytes[1] = command.group;
        bytes[2..4].copy_from_slice(&(index as u16).to_le_bytes());
        bytes[4..6].copy_from_slice(&(command.payload.len() as u16).to_le_bytes());
        bytes[7] = command.version;
        bytes[HEADER_BYTES..total].copy_from_slice(command.payload);
        self.place(hw, index, &bytes[..total]);
        self.pending[index as usize] = Some((command.group, command.opcode));
        self.write = (index + 1) % self.entries();
        hw.write32(TX_WRPTR, self.write);
        Ok(Ticket(index as u16))
    }

    fn place(&self, hw: &mut impl Hardware, index: u32, bytes: &[u8]) {
        let head = bytes.len().min(FIRST_TB_BYTES);
        let stride = self.plan.model.first_tb_stride;
        let cmd_bytes = self.plan.model.cmd_buffer_bytes;
        let first = self.plan.cmd_first.device + u64::from(index * stride);
        self.plan
            .cmd_first
            .write(hw, index * stride, &bytes[..head]);
        let mut tfd = [0u8; MAX_TFD_BYTES];
        put_block(&mut tfd, 0, head, first);
        let mut blocks = 1u16;
        if bytes.len() > head {
            let at = index * cmd_bytes + FIRST_TB_BYTES as u32;
            let rest = self.plan.cmd_buffers.device + u64::from(at);
            self.plan.cmd_buffers.write(hw, at, &bytes[head..]);
            put_block(&mut tfd, 1, bytes.len() - head, rest);
            blocks = 2;
        }
        tfd[..2].copy_from_slice(&blocks.to_le_bytes());
        let tfd_bytes = self.plan.model.tfd_bytes as usize;
        self.plan
            .cmd_ring
            .write(hw, index * self.plan.model.tfd_bytes, &tfd[..tfd_bytes]);
    }

    pub fn poll(
        &mut self,
        hw: &mut impl Hardware,
        out: &mut [u8; PACKET_MAX],
    ) -> Result<Option<Incoming>, Error> {
        let Some(packet) = self.rx.poll(hw, out)? else {
            return Ok(None);
        };
        if packet.sequence & UNSOLICITED != 0 {
            return Ok(Some(Incoming {
                ticket: None,
                packet,
            }));
        }
        let queue = (packet.sequence >> QUEUE_SHIFT) & QUEUE_MASK;
        let index = usize::from(packet.sequence & INDEX_MASK);
        let expected = self.pending.get(index).copied().flatten();
        if queue != 0 || expected != Some((packet.group, packet.command)) {
            return Err(Error::Mismatch(packet.sequence));
        }
        self.pending[index] = None;
        while self.read != self.write && self.pending[self.read as usize].is_none() {
            self.read = (self.read + 1) % self.entries();
        }
        Ok(Some(Incoming {
            ticket: Some(Ticket(packet.sequence)),
            packet,
        }))
    }

    pub fn call(
        &mut self,
        hw: &mut impl Hardware,
        command: &Command<'_>,
        timeout_us: u32,
        out: &mut [u8; PACKET_MAX],
        mut other: impl FnMut(&Incoming, &[u8]),
    ) -> Result<Packet, Error> {
        let ticket = self.send(hw, command)?;
        let deadline = hw.now_us().ok_or(Error::Clock)? + u64::from(timeout_us);
        loop {
            while let Some(incoming) = self.poll(hw, out)? {
                if incoming.ticket == Some(ticket) {
                    return Ok(incoming.packet);
                }
                other(&incoming, &out[..incoming.packet.bytes]);
            }
            pump(hw, &self.interrupts, deadline)?;
        }
    }
}

fn put_block(tfd: &mut [u8], block: usize, length: usize, address: u64) {
    let at = TB_AT + block * TB_BYTES;
    tfd[at..at + 2].copy_from_slice(&(length as u16).to_le_bytes());
    tfd[at + 2..at + TB_BYTES].copy_from_slice(&address.to_le_bytes());
}
