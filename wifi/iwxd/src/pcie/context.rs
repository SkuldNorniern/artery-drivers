use crate::firmware::ucode::IMAGE_ENTRIES;

pub const CONTEXT_BYTES: usize = 104;
pub const IMAGE_MAPS_AT: usize = 128;
pub const SCRATCH_BYTES: usize = IMAGE_MAPS_AT + 3 * IMAGE_ENTRIES * 8;

pub mod context_at {
    pub const PRPH_INFO: usize = 8;
    pub const COMPLETION_HEAD: usize = 16;
    pub const TRANSFER_TAIL: usize = 24;
    pub const COMPLETION_TAIL: usize = 32;
    pub const TRANSFER_BASE: usize = 52;
    pub const COMPLETION_BASE: usize = 60;
    pub const TRANSFER_SIZE: usize = 68;
    pub const COMPLETION_SIZE: usize = 70;
    pub const SCRATCH_BASE: usize = 88;
    pub const SCRATCH_SIZE: usize = 96;
}

pub mod scratch_at {
    pub const MAC_ID: usize = 0;
    pub const VERSION: usize = 2;
    pub const SIZE_DWORDS: usize = 4;
    pub const CONTROL: usize = 8;
    pub const PNVM: usize = 16;
    pub const FREE_RBD: usize = 48;
    use crate::firmware::ucode::IMAGE_ENTRIES;

    pub const UMAC: usize = super::IMAGE_MAPS_AT;
    pub const LMAC: usize = UMAC + IMAGE_ENTRIES * 8;
    pub const PAGING: usize = LMAC + IMAGE_ENTRIES * 8;
}

pub const SCRATCH_RB_SIZE_4K: u32 = 1 << 16;
pub const SCRATCH_MTR_MODE: u32 = 1 << 17;
pub const SCRATCH_MTR_FORMAT_256B: u32 = 0xc_0000;
pub const SCRATCH_CONTROL: u32 = SCRATCH_RB_SIZE_4K | SCRATCH_MTR_MODE | SCRATCH_MTR_FORMAT_256B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context {
    pub prph_info: u64,
    pub completion_head: u64,
    pub transfer_tail: u64,
    pub completion_tail: u64,
    pub transfer_base: u64,
    pub completion_base: u64,
    pub transfer_size: u16,
    pub completion_size: u16,
    pub scratch_base: u64,
}

fn put64(out: &mut [u8], at: usize, value: u64) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn put16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

impl Context {
    pub fn encode(&self) -> [u8; CONTEXT_BYTES] {
        let mut out = [0u8; CONTEXT_BYTES];
        put64(&mut out, context_at::PRPH_INFO, self.prph_info);
        put64(&mut out, context_at::COMPLETION_HEAD, self.completion_head);
        put64(&mut out, context_at::TRANSFER_TAIL, self.transfer_tail);
        put64(&mut out, context_at::COMPLETION_TAIL, self.completion_tail);
        put64(&mut out, context_at::TRANSFER_BASE, self.transfer_base);
        put64(&mut out, context_at::COMPLETION_BASE, self.completion_base);
        put16(&mut out, context_at::TRANSFER_SIZE, self.transfer_size);
        put16(&mut out, context_at::COMPLETION_SIZE, self.completion_size);
        put64(&mut out, context_at::SCRATCH_BASE, self.scratch_base);
        out[context_at::SCRATCH_SIZE..context_at::SCRATCH_SIZE + 4]
            .copy_from_slice(&(SCRATCH_BYTES as u32).to_le_bytes());
        out
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Scratch<'a> {
    pub mac_id: u16,
    pub free_rbd: u64,
    pub umac: &'a [u64],
    pub lmac: &'a [u64],
    pub paging: &'a [u64],
}

fn table(out: &mut [u8], at: usize, entries: &[u64]) {
    for (index, entry) in entries.iter().take(IMAGE_ENTRIES).enumerate() {
        put64(out, at + index * 8, *entry);
    }
}

impl Scratch<'_> {
    pub fn encode(&self) -> [u8; SCRATCH_BYTES] {
        let mut out = [0u8; SCRATCH_BYTES];
        put16(&mut out, scratch_at::MAC_ID, self.mac_id);
        put16(
            &mut out,
            scratch_at::SIZE_DWORDS,
            (SCRATCH_BYTES / 4) as u16,
        );
        out[scratch_at::CONTROL..scratch_at::CONTROL + 4]
            .copy_from_slice(&SCRATCH_CONTROL.to_le_bytes());
        put64(&mut out, scratch_at::FREE_RBD, self.free_rbd);
        table(&mut out, scratch_at::UMAC, self.umac);
        table(&mut out, scratch_at::LMAC, self.lmac);
        table(&mut out, scratch_at::PAGING, self.paging);
        out
    }
}

pub fn pnvm_config(address: u64, bytes: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[..8].copy_from_slice(&address.to_le_bytes());
    out[8..].copy_from_slice(&bytes.to_le_bytes());
    out
}
