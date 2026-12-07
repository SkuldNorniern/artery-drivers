use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use artery_program::dma::{Dma, dma, set_dma_budget};
use core::ptr::{copy_nonoverlapping, read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{Ordering, fence};
use virtioinputd::event::{EVENT_BYTES, Event, decode};
use virtiotransport::irq::Completions;
use virtiotransport::modern::{Error, Modern, Queue, enable_bus_master};
use virtiotransport::window::Window;

const EVENT_QUEUE: u16 = 0;
const QUEUE_ENTRIES: u16 = 16;
const AVAIL_AT: usize = 256;
const USED_AT: usize = 512;
const EVENTS_AT: usize = 1024;
const DMA_BYTES: usize = 4096;
const DESC_WRITE: u16 = 2;

const CONFIG_SELECT: usize = 0;
const CONFIG_SUBSEL: usize = 1;
const CONFIG_SIZE: usize = 2;
const CONFIG_DATA: usize = 8;
const SELECT_ABS_INFO: u8 = 0x12;
const ABS_INFO_BYTES: usize = 20;
const ABS_MT_POSITION_X: u8 = 0x35;
const ABS_MT_POSITION_Y: u8 = 0x36;
const SELECT_EV_BITS: u8 = 0x11;
const EV_ABS: u8 = 0x03;

/// Reads the `virtio_input_absinfo` for one axis: min and max are the first two little-endian words.
/// The range must fit the touch record's u16 coordinates, so a device that declares a wider axis
/// or an empty one is refused.
fn axis_range(device: &Window, axis: u8) -> Option<(i32, i32)> {
    device.write8(CONFIG_SELECT, SELECT_ABS_INFO);
    device.write8(CONFIG_SUBSEL, axis);
    if usize::from(device.read8(CONFIG_SIZE)) < ABS_INFO_BYTES {
        return None;
    }
    let min = device.read32(CONFIG_DATA) as i32;
    let max = device.read32(CONFIG_DATA + 4) as i32;
    let fits = |value: i32| (0..=i32::from(u16::MAX)).contains(&value);
    (fits(min) && fits(max) && min < max).then_some((min, max))
}

/// The declared range of the x and y axes, as the device reports them.
pub type Ranges = [(i32, i32); 2];

/// Reports whether the device names both multi-touch position codes among its absolute axes. The
/// bitmap is one bit per code, starting at the data window.
fn is_multitouch(device: &Window) -> bool {
    device.write8(CONFIG_SELECT, SELECT_EV_BITS);
    device.write8(CONFIG_SUBSEL, EV_ABS);
    let size = usize::from(device.read8(CONFIG_SIZE));
    let has = |code: u8| {
        let byte = usize::from(code / 8);
        byte < size && device.read8(CONFIG_DATA + byte) & (1 << (code % 8)) != 0
    };
    has(ABS_MT_POSITION_X) && has(ABS_MT_POSITION_Y)
}

pub struct Touchpad {
    notify: *mut u16,
    isr: Option<*const u8>,
    completions: Completions,
    memory: Dma,
    avail: u16,
    used: u16,
}

impl Touchpad {
    pub fn open(
        kernel: &mut Kernel,
        function: &CapabilityHandle,
    ) -> Result<(Self, Ranges), &'static [u8]> {
        enable_bus_master(kernel, function).map_err(Error::reason)?;
        let Some(completions) = Completions::open(kernel, function) else {
            return Err(b"no interrupt for the device");
        };
        let (modern, _) = Modern::open(kernel, function, 0).map_err(Error::reason)?;
        if !is_multitouch(&modern.device) {
            modern.reset();
            return Err(b"the device is not a multi-touch device");
        }
        let x = axis_range(&modern.device, ABS_MT_POSITION_X)
            .ok_or(b"the device declares no usable x axis".as_slice())?;
        let y = axis_range(&modern.device, ABS_MT_POSITION_Y)
            .ok_or(b"the device declares no usable y axis".as_slice())?;
        set_dma_budget(kernel, function, u64::from(EVENT_QUEUE), DMA_BYTES);
        let Some(memory) = dma(kernel, function, u64::from(EVENT_QUEUE), DMA_BYTES) else {
            return Err(b"dma memory was refused");
        };
        // SAFETY: the allocation is `DMA_BYTES` long and nothing has the device yet.
        unsafe { write_bytes(memory.virtual_base, 0, DMA_BYTES) };
        for index in 0..QUEUE_ENTRIES {
            let address = memory.device + (EVENTS_AT + usize::from(index) * EVENT_BYTES) as u64;
            write_descriptor(&memory, index, address, EVENT_BYTES as u32, DESC_WRITE);
            write_avail(&memory, index, index);
        }
        set_avail_index(&memory, QUEUE_ENTRIES);
        let queue = Queue {
            size: QUEUE_ENTRIES,
            descriptors: memory.device,
            driver: memory.device + AVAIL_AT as u64,
            device: memory.device + USED_AT as u64,
        };
        let notify = modern
            .setup_queue(EVENT_QUEUE, queue)
            .map_err(Error::reason)?;
        fence(Ordering::SeqCst);
        modern.driver_ok();
        // SAFETY: `notify` is the event queue's doorbell inside the notify window.
        unsafe { write_volatile(notify, EVENT_QUEUE) };
        let touchpad = Self {
            notify,
            isr: modern.isr,
            completions,
            memory,
            avail: QUEUE_ENTRIES,
            used: 0,
        };
        Ok((touchpad, [x, y]))
    }

    /// Sleeps until the device has written an event. Returns after the deadline too, so the caller
    /// re-checks the queue; an event that arrived before the wait is seen by the check.
    pub fn wait(&self, kernel: &mut Kernel) {
        let memory = self.memory.virtual_base;
        let seen = self.used;
        let isr = self.isr;
        self.completions.until(
            kernel,
            || used_index(memory) != seen,
            || {
                if let Some(isr) = isr {
                    // SAFETY: the ISR window is one byte of the device's registers; a read clears it.
                    let _ = unsafe { read_volatile(isr) };
                }
            },
        );
    }

    /// Takes the next event the device wrote, and hands its buffer back to the device.
    pub fn next_event(&mut self) -> Option<Event> {
        let memory = self.memory.virtual_base;
        if used_index(memory) == self.used {
            return None;
        }
        fence(Ordering::Acquire);
        let entry = USED_AT + 4 + usize::from(self.used % QUEUE_ENTRIES) * 8;
        self.used = self.used.wrapping_add(1);
        // SAFETY: the used ring entry, a descriptor id then a length, lies inside the allocation.
        let id = unsafe { read_volatile(memory.add(entry).cast::<u32>()) };
        if id >= u32::from(QUEUE_ENTRIES) {
            return None;
        }
        let index = id as u16;
        let mut record = [0u8; EVENT_BYTES];
        // SAFETY: the buffer for descriptor `index` lies inside the allocation.
        unsafe {
            copy_nonoverlapping(
                memory.add(EVENTS_AT + usize::from(index) * EVENT_BYTES),
                record.as_mut_ptr(),
                EVENT_BYTES,
            );
        }
        self.repost(index);
        decode(&record)
    }

    fn repost(&mut self, index: u16) {
        write_avail(&self.memory, self.avail, index);
        self.avail = self.avail.wrapping_add(1);
        fence(Ordering::Release);
        set_avail_index(&self.memory, self.avail);
        fence(Ordering::SeqCst);
        // SAFETY: `notify` is the event queue's doorbell inside the notify window.
        unsafe { write_volatile(self.notify, EVENT_QUEUE) };
    }
}

fn used_index(memory: *mut u8) -> u16 {
    // SAFETY: the used ring starts at `USED_AT`: flags, then the index.
    unsafe { read_volatile(memory.add(USED_AT + 2).cast::<u16>()) }
}

fn write_descriptor(memory: &Dma, index: u16, address: u64, length: u32, flags: u16) {
    // SAFETY: a descriptor is 16 bytes inside the table at the start of the allocation.
    unsafe {
        let descriptor = memory.virtual_base.add(usize::from(index) * 16);
        descriptor.cast::<u64>().write_unaligned(address);
        descriptor.add(8).cast::<u32>().write_unaligned(length);
        descriptor.add(12).cast::<u16>().write_unaligned(flags);
        descriptor.add(14).cast::<u16>().write_unaligned(0);
    }
}

fn write_avail(memory: &Dma, position: u16, index: u16) {
    // SAFETY: the avail ring entries start at `AVAIL_AT + 4` and hold one u16 each.
    unsafe {
        memory
            .virtual_base
            .add(AVAIL_AT + 4 + usize::from(position % QUEUE_ENTRIES) * 2)
            .cast::<u16>()
            .write_unaligned(index);
    }
}

fn set_avail_index(memory: &Dma, index: u16) {
    // SAFETY: the avail index is the u16 at `AVAIL_AT + 2`.
    unsafe {
        memory
            .virtual_base
            .add(AVAIL_AT + 2)
            .cast::<u16>()
            .write_unaligned(index)
    };
}
