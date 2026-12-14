use artery_abi::capability::{CAPABILITY_DT_REGION_1, CAPABILITY_ENTROPY_SOURCE};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::CapabilityHandle;
use artery_program::dma::{Dma, dma, set_dma_budget};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use core::ptr::{read_volatile, write_bytes};
use core::slice::from_raw_parts;
use core::sync::atomic::{Ordering, fence};
use virtiotransport::irq::Completions;
use virtiotransport::modern::{Doorbell, Error, Modern, Queue};

const DEVICE_RNG: u32 = 4;

/// The request queue holds one descriptor per draw, so a few entries are enough.
const QUEUE_ENTRIES: u16 = 4;
const AVAIL_AT: usize = 256;
const USED_AT: usize = 512;
const DATA_AT: usize = 4096;
/// One draw fills at most one block; the kernel accepts the same size per submit.
const BLOCK_BYTES: usize = 256;
const DMA_BYTES: usize = DATA_AT + BLOCK_BYTES;
const DESC_WRITE: u16 = 2;

pub struct Rng {
    notify: Doorbell,
    modern: Modern,
    completions: Completions,
    memory: Dma,
    avail: u16,
    used: u16,
}

impl Rng {
    fn open(kernel: &mut Kernel, region: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let Some(completions) = Completions::open_device_tree(kernel) else {
            return Err(b"no interrupt for the device");
        };
        let (modern, _) =
            Modern::open_mmio(kernel, region, DEVICE_RNG, 0).map_err(Error::reason)?;
        set_dma_budget(kernel, region, 0, DMA_BYTES);
        let Some(memory) = dma(kernel, region, 0, DMA_BYTES) else {
            return Err(b"dma memory was refused");
        };
        // SAFETY: the allocation is `DMA_BYTES` long and the rings start zeroed.
        unsafe { write_bytes(memory.virtual_base, 0, DATA_AT) };
        let queue = Queue {
            size: QUEUE_ENTRIES,
            descriptors: memory.device,
            driver: memory.device + AVAIL_AT as u64,
            device: memory.device + USED_AT as u64,
        };
        let notify = modern.setup_queue(0, queue).map_err(Error::reason)?;
        modern.driver_ok();
        Ok(Self {
            notify,
            modern,
            completions,
            memory,
            avail: 0,
            used: 0,
        })
    }

    /// Posts one device-writable buffer, rings the queue and waits for the device to fill it.
    /// Returns the number of bytes the device wrote, or `None` when it never answers.
    fn draw(&mut self, kernel: &mut Kernel) -> Option<usize> {
        let device = self.memory.device;
        let slot = usize::from(self.avail % QUEUE_ENTRIES);
        // SAFETY: descriptor 0 is the first 16 bytes of the allocation; the avail ring starts at
        // `AVAIL_AT`: flags, index, then the ring entries. The index is published after the entry.
        unsafe {
            let descriptor = self.memory.virtual_base;
            descriptor
                .cast::<u64>()
                .write_unaligned(device + DATA_AT as u64);
            descriptor
                .add(8)
                .cast::<u32>()
                .write_unaligned(BLOCK_BYTES as u32);
            descriptor.add(12).cast::<u16>().write_unaligned(DESC_WRITE);
            descriptor.add(14).cast::<u16>().write_unaligned(0);
            let avail = self.memory.virtual_base.add(AVAIL_AT);
            avail.add(4 + slot * 2).cast::<u16>().write_unaligned(0);
            fence(Ordering::Release);
            self.avail = self.avail.wrapping_add(1);
            avail.add(2).cast::<u16>().write_unaligned(self.avail);
        }
        fence(Ordering::SeqCst);
        self.notify.ring(0);
        let memory = self.memory.virtual_base;
        let seen = self.used;
        let modern = &self.modern;
        let answered = self.completions.until(
            kernel,
            || {
                // SAFETY: the used index sits at `USED_AT + 2` inside the allocation.
                unsafe { read_volatile(memory.add(USED_AT + 2).cast::<u16>()) != seen }
            },
            || modern.acknowledge(),
        );
        if !answered {
            return None;
        }
        fence(Ordering::Acquire);
        let used_slot = usize::from(seen % QUEUE_ENTRIES);
        self.used = self.used.wrapping_add(1);
        // SAFETY: the used entry is `{ id: u32, len: u32 }` inside the used ring.
        let written = unsafe {
            memory
                .add(USED_AT + 4 + used_slot * 8 + 4)
                .cast::<u32>()
                .read_volatile()
        };
        Some((written as usize).min(BLOCK_BYTES))
    }

    fn bytes(&self, len: usize) -> &[u8] {
        // SAFETY: the data area is `BLOCK_BYTES` long inside the allocation, and `len` never
        // exceeds it.
        unsafe { from_raw_parts(self.memory.virtual_base.add(DATA_AT), len) }
    }
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let source = require(&mut kernel, CAPABILITY_ENTROPY_SOURCE);
    let region = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let mut rng = match Rng::open(&mut kernel, &region) {
        Ok(rng) => rng,
        Err(reason) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"virtiorngd: "),
                    Part::Text(reason),
                    Part::Text(b"\n"),
                ],
            );
            exit(&mut kernel, 1);
        }
    };
    write(
        &mut kernel,
        console,
        &[Part::Text(b"virtiorngd: feeding the entropy pool\n")],
    );
    loop {
        let Some(len) = rng.draw(&mut kernel) else {
            write(
                &mut kernel,
                console,
                &[Part::Text(b"virtiorngd: the device stopped answering\n")],
            );
            exit(&mut kernel, 1);
        };
        if kernel.entropy_submit(&source, rng.bytes(len)).status != 0 {
            write(
                &mut kernel,
                console,
                &[Part::Text(b"virtiorngd: the kernel refused entropy\n")],
            );
            exit(&mut kernel, 1);
        }
    }
}
