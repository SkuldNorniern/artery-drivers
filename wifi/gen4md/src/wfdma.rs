//! Index arithmetic of one WFDMA ring: the slot the driver fills next and the slot the device reads
//! next.
//!
//! Invariant: the device index only moves forward through slots the driver has filled. One slot is
//! always kept empty, so a full ring and an empty ring have different indices. Ring size and
//! register offsets come from the design note (sections 3 and 10), not from this code.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The ring size is below two slots or above the 16-bit index range this code uses.
    Size,
    /// The device reported an index outside the ring.
    OutOfRange,
    /// The device reported an index past the last slot the driver filled.
    PastFill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    size: u16,
    fill: u16,
    device: u16,
}

impl Ring {
    pub fn new(size: u16) -> Result<Self, Error> {
        if !(2..=0x4000).contains(&size) {
            return Err(Error::Size);
        }
        Ok(Self {
            size,
            fill: 0,
            device: 0,
        })
    }

    const fn used(&self) -> u16 {
        (self.fill + self.size - self.device) % self.size
    }

    pub const fn free(&self) -> u16 {
        self.size - 1 - self.used()
    }

    /// The next slot the driver will fill. Written to the CPU index register after each claim.
    pub const fn fill(&self) -> u16 {
        self.fill
    }

    /// Claims the next slot for the driver. Returns `None` when the ring is full.
    pub fn push(&mut self) -> Option<u16> {
        if self.free() == 0 {
            return None;
        }
        let slot = self.fill;
        self.fill = (self.fill + 1) % self.size;
        Some(slot)
    }

    /// Records the device index read from hardware and returns how many slots it released.
    pub fn device_advanced(&mut self, index: u16) -> Result<u16, Error> {
        if index >= self.size {
            return Err(Error::OutOfRange);
        }
        let released = (index + self.size - self.device) % self.size;
        if released > self.used() {
            return Err(Error::PastFill);
        }
        self.device = index;
        Ok(released)
    }
}

/// The two index registers of one ring. The device side reads the CPU index and writes the DMA index.
/// The MMIO implementation lives with the register map; tests use a fake.
pub trait Regs {
    fn write_cpu(&mut self, ring: u8, index: u16);
    fn read_dma(&mut self, ring: u8) -> u16;
}

/// One ring bound to its registers. The ring state is kept here and the registers are written in the
/// same step, so the device never sees a CPU index the ring does not hold.
pub struct Channel<R: Regs> {
    ring: u8,
    state: Ring,
    regs: R,
}

impl<R: Regs> Channel<R> {
    pub fn new(ring: u8, size: u16, regs: R) -> Result<Self, Error> {
        Ok(Self {
            ring,
            state: Ring::new(size)?,
            regs,
        })
    }

    /// Claims the next slot and publishes the new CPU index. `None` when the ring is full; the register
    /// is not written then.
    pub fn submit(&mut self) -> Option<u16> {
        let slot = self.state.push()?;
        self.regs.write_cpu(self.ring, self.state.fill());
        Some(slot)
    }

    /// Reads the DMA index and releases the slots the device has moved over. A device index the driver
    /// never filled is refused and releases nothing.
    pub fn reclaim(&mut self) -> Result<u16, Error> {
        let index = self.regs.read_dma(self.ring);
        self.state.device_advanced(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rule: a ring of N slots holds N minus one descriptors. The empty slot is what tells a full
    // ring from an empty one, so a ring that accepts N descriptors overwrites unread ones.
    #[test]
    fn full_ring_holds_one_less_than_its_size() {
        let mut ring = Ring::new(8).unwrap();
        for expected in 0..7 {
            assert_eq!(ring.push(), Some(expected));
        }
        assert_eq!(ring.push(), None);
    }

    // Rule: a device index beyond the last slot the driver filled is refused, because those slots
    // hold no descriptor yet. Accepting it would release slots the driver never wrote.
    #[test]
    fn device_index_past_the_fill_point_is_refused() {
        let mut ring = Ring::new(8).unwrap();
        ring.push();
        ring.push();
        assert_eq!(ring.device_advanced(3), Err(Error::PastFill));
        assert_eq!(ring.device_advanced(2), Ok(2));
    }

    // Rule: releasing slots across the wrap point frees exactly the slots the device moved over.
    // Hand count: after the reclaim to 5 the ring holds 1 used slot with fill at 6. Five pushes
    // wrap fill to 3 and leave 6 used. The device then moves from 5 to 3, which is 6 slots.
    #[test]
    fn device_advance_across_the_wrap_point_releases_the_moved_slots() {
        let mut ring = Ring::new(8).unwrap();
        for _ in 0..6 {
            ring.push();
        }
        assert_eq!(ring.device_advanced(5), Ok(5));
        for _ in 0..5 {
            ring.push();
        }
        assert_eq!(ring.device_advanced(3), Ok(6));
    }

    /// A fake ring register pair, so the channel is tested without a device.
    struct Fake {
        cpu: Option<u16>,
        dma: u16,
    }

    impl Regs for Fake {
        fn write_cpu(&mut self, _ring: u8, index: u16) {
            self.cpu = Some(index);
        }

        fn read_dma(&mut self, _ring: u8) -> u16 {
            self.dma
        }
    }

    // Rule: the CPU index is published only when a slot was claimed. A full ring that wrote the register
    // anyway would tell the device about descriptors the driver never wrote.
    #[test]
    fn full_ring_does_not_publish_a_cpu_index() {
        let mut channel = Channel::new(15, 2, Fake { cpu: None, dma: 0 }).unwrap();
        assert_eq!(channel.submit(), Some(0));
        assert_eq!(channel.regs.cpu, Some(1));
        channel.regs.cpu = None;
        assert_eq!(channel.submit(), None);
        assert_eq!(channel.regs.cpu, None);
    }

    // Rule: a DMA index past the last filled slot is refused and releases nothing. Accepting it would
    // hand the driver slots the device never read.
    #[test]
    fn device_index_past_the_fill_point_releases_nothing() {
        let mut channel = Channel::new(15, 8, Fake { cpu: None, dma: 0 }).unwrap();
        channel.submit();
        channel.submit();
        channel.regs.dma = 5;
        assert_eq!(channel.reclaim(), Err(Error::PastFill));
        channel.regs.dma = 2;
        assert_eq!(channel.reclaim(), Ok(2));
    }
}
