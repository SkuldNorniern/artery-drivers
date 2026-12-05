use super::Fake;
use crate::pcie::context::{CONTEXT_BYTES, SCRATCH_BYTES, SCRATCH_CONTROL, context_at, scratch_at};
use crate::pcie::regs::{
    AUTO_FUNC_BOOT_ENA, CTXT_INFO_ADDR, CTXT_INFO_BOOT_CTRL, HW_REV, IML_DATA_ADDR, IML_SIZE,
};
use std::vec::Vec;

const FRAME_ALIGN: usize = 64;
const BUFFER: usize = 4096;
const INVALID: u32 = 0x5555_0000;
const IMAGE_ENTRIES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub group: u8,
    pub command: u8,
    pub sequence: u16,
    pub payload: Vec<u8>,
}

#[derive(Default)]
pub(super) struct RxModel {
    pub ring: u64,
    pub used: u64,
    pub status: u64,
    pub size: u32,
    pub doorbell: u32,
    pub free_read: u32,
    pub closed: u32,
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or([0; 8]))
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

impl Fake {
    fn reg(&self, offset: u32) -> u32 {
        self.regs.get(&offset).copied().unwrap_or(0)
    }

    pub(super) fn dma_read(&mut self, address: u64, length: usize) -> Option<Vec<u8>> {
        if !self.bus_master() {
            self.violations.push("dma read without bus master");
            return None;
        }
        if address >> 32 != (address + length as u64 - 1) >> 32 {
            self.violations.push("dma read crosses 4 GiB");
            return None;
        }
        let bytes = self.memory.device_read(address, length);
        if bytes.is_none() {
            self.violations.push("dma read outside pool");
        }
        bytes
    }

    pub(super) fn dma_write(&mut self, address: u64, data: &[u8]) -> bool {
        if !self.bus_master() {
            self.violations.push("dma write without bus master");
            return false;
        }
        let written = self.memory.device_write(address, data);
        if !written {
            self.violations.push("dma write outside pool");
        }
        written
    }

    pub(super) fn verify_boot(&mut self) -> bool {
        if self.reg(CTXT_INFO_BOOT_CTRL) & AUTO_FUNC_BOOT_ENA == 0 {
            self.violations.push("boot without auto function boot");
            return false;
        }
        let address = |low: u32| u64::from(self.reg(low)) | u64::from(self.reg(low + 4)) << 32;
        let (context_at_, loader_at) = (address(CTXT_INFO_ADDR), address(IML_DATA_ADDR));
        let loader_len = self.reg(IML_SIZE) as usize;
        let Some(context) = self.dma_read(context_at_, CONTEXT_BYTES) else {
            return false;
        };
        let Some(loader) = self.dma_read(loader_at, loader_len) else {
            return false;
        };
        self.verified_loader = loader == self.options.loader;
        if !self.verified_loader {
            self.violations.push("loader image differs");
        }
        self.verify_context(&context)
    }

    fn verify_context(&mut self, context: &[u8]) -> bool {
        let scratch_base = le64(context, context_at::SCRATCH_BASE);
        let scratch_size = u32::from_le_bytes(
            context[context_at::SCRATCH_SIZE..context_at::SCRATCH_SIZE + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        if scratch_size as usize != SCRATCH_BYTES {
            self.violations.push("scratch size field wrong");
            return false;
        }
        self.rx.status = le64(context, context_at::COMPLETION_HEAD);
        self.rx.used = le64(context, context_at::COMPLETION_BASE);
        self.rx.size = 1 << le16(context, context_at::COMPLETION_SIZE);
        self.tx.ring = le64(context, context_at::TRANSFER_BASE);
        self.tx.entries = 1 << (le16(context, context_at::TRANSFER_SIZE) + 3);
        self.tx.scratch = scratch_base;
        let Some(scratch) = self.dma_read(scratch_base, SCRATCH_BYTES) else {
            return false;
        };
        self.verify_scratch(&scratch)
    }

    fn verify_scratch(&mut self, scratch: &[u8]) -> bool {
        let mac_id = self.register_read(HW_REV) as u16;
        if le16(scratch, scratch_at::MAC_ID) != mac_id {
            self.violations.push("mac id mismatch");
        }
        let control = u32::from_le_bytes(
            scratch[scratch_at::CONTROL..scratch_at::CONTROL + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        if control != SCRATCH_CONTROL {
            self.violations.push("scratch control flags wrong");
        }
        self.rx.ring = le64(scratch, scratch_at::FREE_RBD);
        self.rx.doorbell = self.posted_descriptors();
        let expected = self.options.sections.clone();
        let mut matched = 0;
        for table in [scratch_at::LMAC, scratch_at::UMAC, scratch_at::PAGING] {
            for index in 0..IMAGE_ENTRIES {
                let entry = le64(scratch, table + index * 8);
                if entry == 0 {
                    break;
                }
                let want = &expected[matched];
                if self.dma_read(entry, want.len()).as_deref() == Some(want.as_slice()) {
                    matched += 1;
                } else {
                    self.violations.push("section image differs");
                    return false;
                }
            }
        }
        self.verified_sections = matched;
        if matched != expected.len() {
            self.violations.push("section count differs");
        }
        true
    }

    fn posted_descriptors(&mut self) -> u32 {
        let mut count = 0;
        while count < self.rx.size {
            let Some(descriptor) = self.dma_read(self.rx.ring + u64::from(count) * 16, 16) else {
                break;
            };
            if le16(&descriptor, 0) == 0 {
                break;
            }
            count += 1;
        }
        count
    }

    pub(super) fn flood_step(&mut self) {
        if self.flood_left == 0 || self.rx.ring == 0 || self.free_buffers() == 0 {
            return;
        }
        self.flood_left -= 1;
        let frames = if self.options.flood_blank {
            Vec::new()
        } else {
            vec![Frame {
                group: 0,
                command: 0x42,
                sequence: 0,
                payload: vec![0; 8],
            }]
        };
        self.deliver(&frames, false);
    }

    pub(super) fn deliver_alive(&mut self) {
        let mut payload = vec![0u8; 144];
        payload[..2].copy_from_slice(&self.options.alive_status.to_le_bytes());
        payload[4..8].copy_from_slice(&77u32.to_le_bytes());
        payload[8..12].copy_from_slice(&0x1234u32.to_le_bytes());
        payload[100..104].copy_from_slice(&5u32.to_le_bytes());
        payload[104..108].copy_from_slice(&6u32.to_le_bytes());
        for (index, word) in self.options.sku.iter().enumerate() {
            payload[116 + index * 4..120 + index * 4].copy_from_slice(&word.to_le_bytes());
        }
        let frame = Frame {
            group: 0,
            command: 1,
            sequence: 0x8000,
            payload,
        };
        self.alive_delivered = true;
        self.deliver(&[frame], true);
    }

    fn free_buffers(&self) -> u32 {
        self.rx.doorbell.wrapping_sub(self.rx.free_read) & (self.rx.size - 1)
    }

    pub(super) fn deliver(&mut self, frames: &[Frame], alive: bool) {
        if self.rx.size == 0 || self.free_buffers() == 0 {
            self.violations.push("no receive buffer posted");
            return;
        }
        let slot = u64::from(self.rx.free_read % self.rx.size);
        let Some(descriptor) = self.dma_read(self.rx.ring + slot * 16, 16) else {
            return;
        };
        let (id, buffer) = (le16(&descriptor, 0), le64(&descriptor, 8));
        let mut image = Vec::new();
        for frame in frames {
            let word = (4 + frame.payload.len()) as u32;
            image.extend(word.to_le_bytes());
            image.extend([frame.command, frame.group]);
            image.extend(frame.sequence.to_le_bytes());
            image.extend(&frame.payload);
            image.resize(image.len().next_multiple_of(FRAME_ALIGN), 0);
        }
        assert!(image.len() + 4 <= BUFFER, "frames exceed one buffer");
        image.extend(INVALID.to_le_bytes());
        if !self.dma_write(buffer, &image) {
            return;
        }
        self.complete(id, alive);
    }

    fn complete(&mut self, id: u16, alive: bool) {
        let used = self.rx.used + u64::from(self.rx.closed % self.rx.size) * 32;
        let mut entry = [0u8; 32];
        entry[4..6].copy_from_slice(&id.to_le_bytes());
        self.dma_write(used, &entry);
        self.rx.closed += 1;
        self.rx.free_read += 1;
        let closed = (self.rx.closed % self.rx.size) as u16;
        self.dma_write(self.rx.status, &closed.to_le_bytes());
        self.raise(true, alive);
    }
}
