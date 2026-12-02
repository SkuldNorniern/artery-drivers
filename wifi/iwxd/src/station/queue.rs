use super::encode::{TxHead, tx_head};
use super::layout::{TX_QUEUE_ID, tx_command, tx_descriptor};
use crate::pcie::dma::{Arena, Span};
use crate::pcie::regs::TX_WRPTR;
use crate::pcie::{Error, Hardware};

pub const ENTRIES: u32 = 64;
pub const SIZE_CODE: u32 = ENTRIES.ilog2() - 3;
const HEAD_STRIDE: u32 = 128;
const DATA_STRIDE: u32 = 2560;
const ALIGN: u32 = 256;
const BYTE_COUNT_ALIGN: u32 = 128;

#[derive(Debug, Clone, Copy)]
pub struct TxQueue {
    descriptors: Span,
    byte_counts: Span,
    heads: Span,
    data: Span,
    write: u32,
    read: u32,
}

impl TxQueue {
    pub fn build(hw: &mut impl Hardware, arena: &mut Arena) -> Result<Self, Error> {
        let descriptors = arena.alloc(hw, ENTRIES * tx_descriptor::BYTES as u32, ALIGN)?;
        let byte_counts =
            arena.alloc(hw, tx_descriptor::BYTE_COUNT_BYTES as u32, BYTE_COUNT_ALIGN)?;
        let heads = arena.alloc(hw, ENTRIES * HEAD_STRIDE, ALIGN)?;
        let data = arena.alloc(hw, ENTRIES * DATA_STRIDE, ALIGN)?;
        descriptors.zero(hw);
        byte_counts.zero(hw);
        Ok(Self {
            descriptors,
            byte_counts,
            heads,
            data,
            write: 0,
            read: 0,
        })
    }

    pub const fn descriptors_address(&self) -> u64 {
        self.descriptors.device
    }

    pub const fn byte_counts_address(&self) -> u64 {
        self.byte_counts.device
    }

    pub fn reset(&mut self) {
        self.write = 0;
        self.read = 0;
    }

    pub const fn in_flight(&self) -> u32 {
        (self.write + ENTRIES - self.read) % ENTRIES
    }

    pub fn complete(&mut self, index: u8) {
        let index = u32::from(index);
        if index < ENTRIES && (index + ENTRIES - self.read) % ENTRIES < self.in_flight() {
            self.read = (index + 1) % ENTRIES;
        }
    }

    pub fn submit(
        &mut self,
        hw: &mut impl Hardware,
        header: &[u8],
        payload: &[u8],
        protected: bool,
        rate: u32,
    ) -> Result<(), Error> {
        if self.in_flight() >= ENTRIES - 1 {
            return Err(Error::QueueFull);
        }
        if payload.len() > DATA_STRIDE as usize {
            return Err(Error::TooLarge);
        }
        let index = self.write;
        let mut head = [0u8; HEAD_STRIDE as usize];
        let frame = header.len() + payload.len();
        let head_bytes = tx_head(
            &TxHead {
                sequence: (TX_QUEUE_ID << 8) | index as u16,
                length: frame as u16,
                header,
                protected,
                rate,
            },
            &mut head,
        );
        let head_at = index * HEAD_STRIDE;
        self.heads.write(hw, head_at, &head[..head_bytes]);
        let head_device = self.heads.device + u64::from(head_at);
        let mut blocks = [(0usize, 0u64); 3];
        blocks[0] = (tx_command::FIRST_BLOCK_BYTES, head_device);
        blocks[1] = (
            head_bytes - tx_command::FIRST_BLOCK_BYTES,
            head_device + tx_command::FIRST_BLOCK_BYTES as u64,
        );
        let mut count = 2;
        if !payload.is_empty() {
            let data_at = index * DATA_STRIDE;
            self.data.write(hw, data_at, payload);
            blocks[2] = (payload.len(), self.data.device + u64::from(data_at));
            count = 3;
        }
        let mut tfd = [0u8; tx_descriptor::BYTES];
        tfd[tx_descriptor::BLOCKS_AT..tx_descriptor::BLOCKS_AT + 2]
            .copy_from_slice(&(count as u16).to_le_bytes());
        for (block, (length, address)) in blocks.iter().take(count).enumerate() {
            let at = tx_descriptor::BLOCK_AT + block * tx_descriptor::BLOCK_BYTES;
            tfd[at..at + 2].copy_from_slice(&(*length as u16).to_le_bytes());
            tfd[at + 2..at + tx_descriptor::BLOCK_BYTES].copy_from_slice(&address.to_le_bytes());
        }
        self.descriptors
            .write(hw, index * tx_descriptor::BYTES as u32, &tfd);
        let used = tx_descriptor::BLOCK_AT + count * tx_descriptor::BLOCK_BYTES;
        let chunks = used.div_ceil(tx_descriptor::FETCH_CHUNK_BYTES) - 1;
        let entry = frame as u16 | ((chunks as u16) << tx_descriptor::BYTE_COUNT_CHUNK_SHIFT);
        self.byte_counts.write(hw, index * 2, &entry.to_le_bytes());
        self.write = (index + 1) % ENTRIES;
        hw.write32(TX_WRPTR, (u32::from(TX_QUEUE_ID) << 16) | self.write);
        Ok(())
    }
}
