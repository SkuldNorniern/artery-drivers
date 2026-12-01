use crate::pcie::dma::{CHUNK_LIMIT, Chunk, PAGE};
use std::vec::Vec;

struct Block {
    base: u64,
    data: Vec<u8>,
}

pub struct Memory {
    blocks: Vec<Block>,
    next: u64,
    limit: usize,
}

impl Memory {
    pub fn new(first: u64, limit: usize) -> Self {
        Self {
            blocks: Vec::new(),
            next: first,
            limit,
        }
    }

    pub fn allocate(&mut self, bytes: u32) -> Option<Chunk> {
        if bytes == 0 || bytes > CHUNK_LIMIT || self.blocks.len() >= self.limit {
            return None;
        }
        let bytes = bytes.next_multiple_of(PAGE);
        let base = self.next.next_multiple_of(u64::from(PAGE));
        self.next = base + u64::from(bytes);
        self.blocks.push(Block {
            base,
            data: vec![0xdd; bytes as usize],
        });
        Some(Chunk {
            id: (self.blocks.len() - 1) as u16,
            device: base,
            bytes,
        })
    }

    pub fn write(&mut self, chunk: u16, offset: u32, data: &[u8]) {
        let block = &mut self.blocks[usize::from(chunk)];
        block.data[offset as usize..offset as usize + data.len()].copy_from_slice(data);
    }

    pub fn address_of(&self, chunk: u16, offset: u32) -> u64 {
        self.blocks[usize::from(chunk)].base + u64::from(offset)
    }

    pub fn read(&self, chunk: u16, offset: u32, out: &mut [u8]) {
        let block = &self.blocks[usize::from(chunk)];
        out.copy_from_slice(&block.data[offset as usize..offset as usize + out.len()]);
    }

    pub fn device_read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        let block = self.blocks.iter().find(|block| {
            address >= block.base && address < block.base + block.data.len() as u64
        })?;
        let at = (address - block.base) as usize;
        block.data.get(at..at + length).map(<[u8]>::to_vec)
    }

    pub fn device_write(&mut self, address: u64, data: &[u8]) -> bool {
        let Some(block) = self
            .blocks
            .iter_mut()
            .find(|block| address >= block.base && address < block.base + block.data.len() as u64)
        else {
            return false;
        };
        let at = (address - block.base) as usize;
        match block.data.get_mut(at..at + data.len()) {
            Some(target) => {
                target.copy_from_slice(data);
                true
            }
            None => false,
        }
    }
}
