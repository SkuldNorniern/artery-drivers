use core::ptr::{read_volatile, write_volatile};

#[derive(Clone, Copy)]
pub struct Window {
    pub base: *mut u8,
}

impl Window {
    pub fn read8(&self, offset: usize) -> u8 {
        // SAFETY: the window maps a BAR range the device declared and callers stay inside it.
        unsafe { read_volatile(self.base.add(offset)) }
    }

    pub fn read16(&self, offset: usize) -> u16 {
        // SAFETY: as `read8`.
        unsafe { read_volatile(self.base.add(offset).cast::<u16>()) }
    }

    pub fn read32(&self, offset: usize) -> u32 {
        // SAFETY: as `read8`.
        unsafe { read_volatile(self.base.add(offset).cast::<u32>()) }
    }

    pub fn read64(&self, offset: usize) -> u64 {
        u64::from(self.read32(offset)) | u64::from(self.read32(offset + 4)) << 32
    }

    pub fn write8(&self, offset: usize, value: u8) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset), value) }
    }

    pub fn write16(&self, offset: usize, value: u16) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset).cast::<u16>(), value) }
    }

    pub fn write32(&self, offset: usize, value: u32) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset).cast::<u32>(), value) }
    }

    pub fn write64(&self, offset: usize, value: u64) {
        self.write32(offset, value as u32);
        self.write32(offset + 4, (value >> 32) as u32);
    }
}
