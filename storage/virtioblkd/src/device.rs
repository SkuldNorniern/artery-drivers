use artery_abi::block_provider::{
    BlockProviderInfo, BlockRequest, FLAG_FLUSH, IDENTITY_BYTES, OP_FLUSH, OP_READ, OP_WRITE,
};
use artery_abi::capability::CAPABILITY_DT_IRQ_1;
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::process::PROCESS_ARGS_CAPACITY;
use artery_abi::wait::CapabilityHandle;
use artery_program::dma::{Dma, dma, set_dma_budget};
use artery_program::{Kernel, argument, arguments, kernel, require};
use blockport::bench;
use blockport::driver::Disk;
use core::ptr::{addr_of, addr_of_mut, copy_nonoverlapping, read_volatile, write_bytes};
use core::sync::atomic::{Ordering, fence};
use virtiotransport::irq::Completions;
use virtiotransport::modern::{Doorbell, Error, Modern, Queue, enable_bus_master};

const FEATURE_FLUSH: u32 = 1 << 9;
const DEVICE_BLOCK: u32 = 2;

const QUEUE_ENTRIES: u16 = 16;
const AVAIL_AT: usize = 256;
const USED_AT: usize = 512;
const HEADER_AT: usize = 1024;
const STATUS_AT: usize = 1040;
const ID_AT: usize = 1056;
const DATA_AT: usize = 4096;
const DATA_BYTES: usize = 65536;
const DMA_BYTES: usize = DATA_AT + DATA_BYTES;
const SECTOR: u32 = 512;

const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;

const ERRNO_IO: i32 = -5;
const BENCH_STACK_BYTES: usize = 16384;

static mut BENCH_PROVIDER: CapabilityHandle = CapabilityHandle::empty();
static mut BENCH_STACK: [u128; BENCH_STACK_BYTES / size_of::<u128>()] =
    [0; BENCH_STACK_BYTES / size_of::<u128>()];

extern "C" fn bench_thread() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    // SAFETY: written once before this thread starts and never again.
    let provider = unsafe { addr_of!(BENCH_PROVIDER).read() };
    bench::run(&mut kernel, console, &provider, b"ring3");
    loop {
        let _ = kernel.wait_ms(60_000);
    }
}

pub struct Block {
    notify: Doorbell,
    modern: Modern,
    completions: Completions,
    memory: Dma,
    avail: u16,
    used: u16,
    flush: bool,
    bench: bool,
}

impl Block {
    fn descriptor(&self, index: usize) -> *mut u8 {
        // SAFETY: the descriptor table fills the first 256 bytes of the allocation.
        unsafe { self.memory.virtual_base.add(index * 16) }
    }

    fn set_descriptor(&self, index: usize, address: u64, length: u32, flags: u16, next: u16) {
        let descriptor = self.descriptor(index);
        // SAFETY: a descriptor is 16 bytes inside the table.
        unsafe {
            descriptor.cast::<u64>().write_unaligned(address);
            descriptor.add(8).cast::<u32>().write_unaligned(length);
            descriptor.add(12).cast::<u16>().write_unaligned(flags);
            descriptor.add(14).cast::<u16>().write_unaligned(next);
        }
    }

    fn submit(
        &mut self,
        kernel: &mut Kernel,
        kind: u32,
        sector: u64,
        data: usize,
        to_device: bool,
    ) -> bool {
        let device = self.memory.device;
        // SAFETY: the header and status areas lie inside the allocation.
        unsafe {
            let header = self.memory.virtual_base.add(HEADER_AT);
            header.cast::<u32>().write_unaligned(kind);
            header.add(4).cast::<u32>().write_unaligned(0);
            header.add(8).cast::<u64>().write_unaligned(sector);
            self.memory.virtual_base.add(STATUS_AT).write(0xFF);
        }
        self.set_descriptor(
            0,
            device + HEADER_AT as u64,
            16,
            DESC_NEXT,
            if data == 0 { 2 } else { 1 },
        );
        if data != 0 {
            let address = if kind == T_GET_ID {
                device + ID_AT as u64
            } else {
                device + DATA_AT as u64
            };
            let flags = DESC_NEXT | if to_device { 0 } else { DESC_WRITE };
            self.set_descriptor(1, address, data as u32, flags, 2);
        }
        self.set_descriptor(2, device + STATUS_AT as u64, 1, DESC_WRITE, 0);
        // SAFETY: the avail ring starts at `AVAIL_AT`: flags, index, then the ring entries.
        unsafe {
            let avail = self.memory.virtual_base.add(AVAIL_AT);
            let slot = usize::from(self.avail % QUEUE_ENTRIES);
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
                // SAFETY: the used ring starts at `USED_AT`: flags, then the index.
                unsafe { read_volatile(memory.add(USED_AT + 2).cast::<u16>()) != seen }
            },
            || modern.acknowledge(),
        );
        if !answered {
            return false;
        }
        fence(Ordering::Acquire);
        self.used = self.used.wrapping_add(1);
        // SAFETY: the status byte is inside the allocation.
        unsafe { self.memory.virtual_base.add(STATUS_AT).read_volatile() == 0 }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: the data area follows the control structures inside the allocation.
        unsafe { self.memory.virtual_base.add(DATA_AT) }
    }
}

impl Disk for Block {
    const NAME: &'static [u8] = b"virtioblkd";

    fn open(
        kernel: &mut Kernel,
        function: Option<&CapabilityHandle>,
    ) -> Result<(Self, BlockProviderInfo), &'static [u8]> {
        let function = function.ok_or(b"no PCI function granted".as_slice())?;
        enable_bus_master(kernel, function).map_err(Error::reason)?;
        let Some(completions) = Completions::open(kernel, function) else {
            return Err(b"no interrupt for the device");
        };
        let (modern, offered) =
            Modern::open(kernel, function, FEATURE_FLUSH).map_err(Error::reason)?;
        attach(kernel, function, completions, modern, offered)
    }

    fn open_device_tree(
        kernel: &mut Kernel,
        region: &CapabilityHandle,
    ) -> Result<(Self, BlockProviderInfo), &'static [u8]> {
        let Some(completions) = device_tree_completions(kernel) else {
            return Err(b"no interrupt for the device");
        };
        let (modern, offered) = Modern::open_mmio(kernel, region, DEVICE_BLOCK, FEATURE_FLUSH)
            .map_err(Error::reason)?;
        attach(kernel, region, completions, modern, offered)
    }

    fn registered(&mut self, kernel: &mut Kernel, provider: &CapabilityHandle, _adopted: bool) {
        if !self.bench {
            return;
        }
        // SAFETY: no other thread exists, so this is the only access.
        unsafe { addr_of_mut!(BENCH_PROVIDER).write(*provider) };
        // SAFETY: the stack is handed to the one thread started here.
        let top = unsafe {
            addr_of_mut!(BENCH_STACK)
                .cast::<u8>()
                .add(BENCH_STACK_BYTES)
        };
        let _ = kernel.thread_create(bench_thread as *const () as u64, top as u64);
    }

    fn execute(&mut self, kernel: &mut Kernel, request: &BlockRequest, slot: &mut [u8]) -> i32 {
        let bytes = request.blocks as usize * SECTOR as usize;
        let ok = match request.op {
            OP_READ => {
                let done = self.submit(kernel, T_IN, request.lba, bytes, false);
                if done {
                    // SAFETY: `request_fits` bounded `bytes` by the slot, the same size as the data area.
                    unsafe { copy_nonoverlapping(self.data(), slot.as_mut_ptr(), bytes) };
                }
                done
            }
            OP_WRITE => {
                // SAFETY: as above.
                unsafe { copy_nonoverlapping(slot.as_ptr(), self.data(), bytes) };
                self.submit(kernel, T_OUT, request.lba, bytes, true)
            }
            OP_FLUSH if self.flush => self.submit(kernel, T_FLUSH, 0, 0, true),
            OP_FLUSH => true,
            _ => false,
        };
        if ok { 0 } else { ERRNO_IO }
    }
}

fn device_tree_completions(kernel: &mut Kernel) -> Option<Completions> {
    let authority = require(kernel, CAPABILITY_DT_IRQ_1);
    let mut interrupt = CapabilityHandle::empty();
    if kernel
        .device_tree_interrupt_open(&authority, &mut interrupt)
        .status
        != 0
    {
        return None;
    }
    Completions::on(kernel, interrupt)
}

/// Brings an opened transport up: the queue, the identity and the capacity of the disk. `grant` is
/// the PCI function or the device-tree window the transport was opened through.
fn attach(
    kernel: &mut Kernel,
    grant: &CapabilityHandle,
    completions: Completions,
    modern: Modern,
    offered: u32,
) -> Result<(Block, BlockProviderInfo), &'static [u8]> {
    let flush = offered & FEATURE_FLUSH != 0;
    set_dma_budget(kernel, grant, 0, DMA_BYTES);
    let Some(memory) = dma(kernel, grant, 0, DMA_BYTES) else {
        return Err(b"dma memory was refused");
    };
    // SAFETY: the allocation is `DMA_BYTES` long.
    unsafe { write_bytes(memory.virtual_base, 0, DATA_AT) };
    let queue = Queue {
        size: QUEUE_ENTRIES,
        descriptors: memory.device,
        driver: memory.device + AVAIL_AT as u64,
        device: memory.device + USED_AT as u64,
    };
    let notify = modern.setup_queue(0, queue).map_err(Error::reason)?;
    modern.driver_ok();
    let capacity = modern.device.read64(0);
    if capacity == 0 {
        return Err(b"the disk reports no capacity");
    }
    let mut block = Block {
        notify,
        modern,
        completions,
        memory,
        avail: 0,
        used: 0,
        flush,
        bench: {
            let mut storage = [0u8; PROCESS_ARGS_CAPACITY];
            let words = arguments(kernel, &mut storage);
            (1..4).any(|index| argument(words, index) == Some(b"bench"))
        },
    };
    let mut identity = [0u8; IDENTITY_BYTES];
    if block.submit(kernel, T_GET_ID, 0, 20, false) {
        // SAFETY: the device wrote the 20-byte serial at `ID_AT`.
        unsafe {
            copy_nonoverlapping(
                block.memory.virtual_base.add(ID_AT),
                identity.as_mut_ptr(),
                20,
            );
        }
    }
    if identity == [0u8; IDENTITY_BYTES] {
        identity[..10].copy_from_slice(b"virtioblkd");
    }
    let info = BlockProviderInfo {
        block_size: SECTOR,
        flags: if flush { FLAG_FLUSH } else { 0 },
        block_count: capacity,
        max_transfer_blocks: (DATA_BYTES / SECTOR as usize) as u32,
        queue_depth: 8,
        slot_bytes: DATA_BYTES as u32,
        identity,
        ..BlockProviderInfo::zeroed()
    };
    Ok((block, info))
}
