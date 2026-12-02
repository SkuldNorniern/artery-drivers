use super::{Event, Fake, Frame};
use crate::pcie::context::{SCRATCH_BYTES, scratch_at};
use std::vec::Vec;

const TFD_BYTES: usize = 256;
const TB_AT: usize = 2;
const TB_BYTES: usize = 10;
const TB_LIMIT: usize = 25;
const WIDE_HEADER: usize = 8;
const RESPONSE_DELAY_US: u64 = 200;
const ECHO: u8 = 0x03;
const TX_RESPONSE: u8 = 0x1c;
const PNVM_GROUP: u8 = 0x0c;
const PNVM_COMMAND: u8 = 0xfe;
const DESCRIPTORS: usize = 64;

#[derive(Default)]
pub(super) struct TxModel {
    pub ring: u64,
    pub entries: u32,
    pub read: u32,
    pub scratch: u64,
}

#[derive(Default)]
pub(super) struct DataQueue {
    pub ring: u64,
    pub byte_counts: u64,
    pub entries: u32,
    pub read: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transmitted {
    pub queue: u32,
    pub index: u32,
    pub bytes: Vec<u8>,
    pub byte_count: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub command: u8,
    pub group: u8,
    pub version: u8,
    pub sequence: u16,
    pub payload: Vec<u8>,
}

impl Fake {
    pub(super) fn ring_command_doorbell(&mut self, value: u32) {
        let (write, queue) = (value & 0xffff, value >> 16);
        if queue != 0 {
            self.ring_data_doorbell(queue, write);
            return;
        }
        if self.tx.entries == 0 || write >= self.tx.entries {
            self.violations.push("command doorbell out of range");
            return;
        }
        while self.tx.read != write {
            let index = self.tx.read;
            self.tx.read = (index + 1) % self.tx.entries;
            let Some(command) = self.fetch_command(index) else {
                return;
            };
            self.respond(command);
        }
    }

    fn fetch_blocks(&mut self, ring: u64, index: u32) -> Option<Vec<u8>> {
        let tfd = self.dma_read(ring + u64::from(index) * TFD_BYTES as u64, TFD_BYTES)?;
        let blocks = usize::from(u16::from_le_bytes([tfd[0], tfd[1]]) & 0x1f);
        if blocks == 0 || blocks > TB_LIMIT {
            self.violations.push("descriptor block count invalid");
            return None;
        }
        let mut bytes = Vec::new();
        for block in 0..blocks {
            let at = TB_AT + block * TB_BYTES;
            let length = usize::from(u16::from_le_bytes([tfd[at], tfd[at + 1]]));
            let address = u64::from_le_bytes(tfd[at + 2..at + 10].try_into().unwrap_or([0; 8]));
            bytes.extend(self.dma_read(address, length)?);
        }
        Some(bytes)
    }

    fn fetch_command(&mut self, index: u32) -> Option<Received> {
        let bytes = self.fetch_blocks(self.tx.ring, index)?;
        self.parse_command(index, &bytes)
    }

    fn ring_data_doorbell(&mut self, queue: u32, write: u32) {
        let Some(model) = self.queues.get(&queue) else {
            self.violations
                .push("doorbell for a queue nobody configured");
            return;
        };
        let (ring, byte_counts, entries, mut read) =
            (model.ring, model.byte_counts, model.entries, model.read);
        if write >= entries {
            self.violations.push("data doorbell out of range");
            return;
        }
        while read != write {
            let index = read;
            read = (read + 1) % entries;
            let Some(bytes) = self.fetch_blocks(ring, index) else {
                break;
            };
            let Some(count) = self.dma_read(byte_counts + u64::from(index) * 2, 2) else {
                break;
            };
            self.transmitted.push(Transmitted {
                queue,
                index,
                bytes,
                byte_count: u16::from_le_bytes([count[0], count[1]]),
            });
            let response = Frame {
                group: 0,
                command: TX_RESPONSE,
                sequence: ((queue << 8) | index) as u16,
                payload: vec![0; 44],
            };
            self.schedule(RESPONSE_DELAY_US, Event::Deliver(vec![response]));
        }
        if let Some(model) = self.queues.get_mut(&queue) {
            model.read = read;
        }
    }

    fn parse_command(&mut self, index: u32, bytes: &[u8]) -> Option<Received> {
        if bytes.len() < WIDE_HEADER {
            self.violations.push("command shorter than header");
            return None;
        }
        let sequence = u16::from_le_bytes([bytes[2], bytes[3]]);
        let length = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
        if sequence != index as u16 || length != bytes.len() - WIDE_HEADER {
            self.violations.push("command sequence or length wrong");
        }
        Some(Received {
            command: bytes[0],
            group: bytes[1],
            version: bytes[7],
            sequence,
            payload: bytes[WIDE_HEADER..].to_vec(),
        })
    }

    fn respond(&mut self, command: Received) {
        self.received.push(command.clone());
        if self.options.silent_commands {
            return;
        }
        let payload = if command.command == ECHO && command.group == 0 {
            command.payload.clone()
        } else if self.options.station {
            self.station_reply(&command)
        } else {
            vec![0; 4]
        };
        let mut frames = Vec::new();
        if let Some(notice) = self.options.notify_before_response.take() {
            frames.push(notice);
        }
        frames.push(Frame {
            group: command.group,
            command: command.command,
            sequence: command.sequence,
            payload,
        });
        self.schedule(RESPONSE_DELAY_US, Event::Deliver(frames));
    }

    pub(super) fn verify_pnvm(&mut self) -> bool {
        let Some(scratch) = self.dma_read(self.tx.scratch, SCRATCH_BYTES) else {
            return false;
        };
        let at = scratch_at::PNVM;
        let base = u64::from_le_bytes(scratch[at..at + 8].try_into().unwrap_or([0; 8]));
        let size = u32::from_le_bytes(scratch[at + 8..at + 12].try_into().unwrap_or([0; 4]));
        let expected: Vec<u8> = self.options.pnvm.concat();
        if size as usize != expected.len() {
            self.violations.push("pnvm size wrong");
            return false;
        }
        let image = if self.options.fragmented {
            self.read_fragments(base)
        } else {
            self.dma_read(base, expected.len())
        };
        if image.as_deref() != Some(expected.as_slice()) {
            self.violations.push("pnvm image differs");
            return false;
        }
        self.pnvm = image;
        true
    }

    fn read_fragments(&mut self, table: u64) -> Option<Vec<u8>> {
        let descriptors = self.dma_read(table, DESCRIPTORS * 8)?;
        let chunks = self.options.pnvm.clone();
        let mut image = Vec::new();
        for (index, chunk) in chunks.iter().enumerate() {
            let address = u64::from_le_bytes(
                descriptors[index * 8..index * 8 + 8]
                    .try_into()
                    .unwrap_or([0; 8]),
            );
            image.extend(self.dma_read(address, chunk.len())?);
        }
        Some(image)
    }

    pub(super) fn deliver_pnvm_done(&mut self) {
        let frame = Frame {
            group: PNVM_GROUP,
            command: PNVM_COMMAND,
            sequence: 0x8000,
            payload: vec![0; 4],
        };
        self.deliver(&[frame], false);
    }
}
