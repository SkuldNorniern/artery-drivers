use artery_abi::errno as abi_errno;
use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use core::slice::from_raw_parts_mut;

pub struct Region {
    pub object: CapabilityHandle,
    base: *mut u8,
    bytes: usize,
}

impl Region {
    pub fn create(kernel: &mut Kernel, bytes: usize) -> Result<Self, i32> {
        let mut object = CapabilityHandle::empty();
        let created = kernel.mem_object_create(bytes as u64, &mut object).status;
        if created != 0 {
            return Err(created);
        }
        let mut base = 0u64;
        let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
        let mapped = kernel.mem_object_map(&object, rights, &mut base).status;
        if mapped != 0 || base == 0 {
            return Err(if mapped != 0 {
                mapped
            } else {
                abi_errno::ENOMEM
            });
        }
        Ok(Self {
            object,
            base: base as *mut u8,
            bytes,
        })
    }

    pub const fn len(&self) -> usize {
        self.bytes
    }

    pub const fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// # Safety
    /// No byte that a transfer in flight covers may be read or written through the slice.
    pub unsafe fn bytes_mut(&mut self, length: usize) -> &mut [u8] {
        // SAFETY: `base` maps `bytes` writable bytes for the life of the process, the length is
        // clamped to them and `&mut self` makes this the only slice; the caller's obligation
        // above covers bytes a transfer owns.
        unsafe { from_raw_parts_mut(self.base, length.min(self.bytes)) }
    }
}
