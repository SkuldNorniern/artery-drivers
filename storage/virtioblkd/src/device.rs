use artery_abi::block_provider::{
    BlockProviderInfo, BlockRequest, FLAG_FLUSH, IDENTITY_BYTES, OP_FLUSH, OP_READ, OP_WRITE,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::process::PROCESS_ARGS_CAPACITY;
use artery_abi::wait::CapabilityHandle;
use artery_program::dma::{Dma, dma};
use artery_program::{Kernel, argument, arguments, kernel, require};
use blockport::bench;
use blockport::driver::Disk;
use blockport::irq::Completions;
use core::ptr::{
    addr_of, addr_of_mut, copy_nonoverlapping, read_volatile, write_bytes, write_volatile,
};
use core::sync::atomic::{Ordering, fence};

const COMMAND: u64 = 0x04;
const COMMAND_MASTER: u64 = 1 << 2;
const STATUS_REGISTER: u64 = 0x06;
const CAPABILITY_LIST_BIT: u64 = 1 << 4;
const CAPABILITY_POINTER: u64 = 0x34;
const VENDOR_CAPABILITY: u64 = 0x09;
const CFG_COMMON: u8 = 1;
const CFG_NOTIFY: u8 = 2;
const CFG_ISR: u8 = 3;
const CFG_DEVICE: u8 = 4;

const DEVICE_FEATURE_SELECT: usize = 0;
const DEVICE_FEATURE: usize = 4;
const DRIVER_FEATURE_SELECT: usize = 8;
const DRIVER_FEATURE: usize = 12;
const DEVICE_STATUS: usize = 20;
const QUEUE_SELECT: usize = 22;
const MSIX_CONFIG: usize = 16;
const QUEUE_SIZE: usize = 24;
const QUEUE_MSIX_VECTOR: usize = 26;
const NO_VECTOR: u16 = 0xFFFF;
const QUEUE_ENABLE: usize = 28;
const QUEUE_NOTIFY_OFF: usize = 30;
const QUEUE_DESC: usize = 32;
const QUEUE_DRIVER: usize = 40;
const QUEUE_DEVICE: usize = 48;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const FEATURE_FLUSH: u32 = 1 << 9;
const FEATURE_VERSION_1_HIGH: u32 = 1;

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

struct Window {
    base: *mut u8,
}

impl Window {
    fn read8(&self, offset: usize) -> u8 {
        // SAFETY: the window maps a BAR range the device declared and callers stay inside it.
        unsafe { read_volatile(self.base.add(offset)) }
    }

    fn write8(&self, offset: usize, value: u8) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset), value) }
    }

    fn read16(&self, offset: usize) -> u16 {
        // SAFETY: as `read8`.
        unsafe { read_volatile(self.base.add(offset).cast::<u16>()) }
    }

    fn write16(&self, offset: usize, value: u16) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset).cast::<u16>(), value) }
    }

    fn read32(&self, offset: usize) -> u32 {
        // SAFETY: as `read8`.
        unsafe { read_volatile(self.base.add(offset).cast::<u32>()) }
    }

    fn write32(&self, offset: usize, value: u32) {
        // SAFETY: as `read8`.
        unsafe { write_volatile(self.base.add(offset).cast::<u32>(), value) }
    }

    fn write64(&self, offset: usize, value: u64) {
        self.write32(offset, value as u32);
        self.write32(offset + 4, (value >> 32) as u32);
    }

    fn read64(&self, offset: usize) -> u64 {
        u64::from(self.read32(offset)) | u64::from(self.read32(offset + 4)) << 32
    }
}

pub struct Block {
    notify: *mut u16,
    isr: Option<*const u8>,
    completions: Completions,
    memory: Dma,
    avail: u16,
    used: u16,
    flush: bool,
    bench: bool,
}

struct Windows {
    common: Option<(u8, u32)>,
    notify: Option<(u8, u32, u32)>,
    device: Option<(u8, u32)>,
    isr: Option<(u8, u32)>,
}

fn find_windows(kernel: &mut Kernel, function: &CapabilityHandle) -> Option<Windows> {
    let status = kernel.pci_config_read(function, STATUS_REGISTER, 2);
    if status.errno != 0 || status.result as u64 & CAPABILITY_LIST_BIT == 0 {
        return None;
    }
    let mut windows = Windows {
        common: None,
        notify: None,
        device: None,
        isr: None,
    };
    let mut at = kernel
        .pci_config_read(function, CAPABILITY_POINTER, 1)
        .result as u64
        & 0xFC;
    for _ in 0..48 {
        if at < 0x40 {
            break;
        }
        let head = kernel.pci_config_read(function, at, 4).result as u64;
        if head & 0xFF == VENDOR_CAPABILITY {
            let kind = (head >> 24) as u8;
            let bar = kernel.pci_config_read(function, at + 4, 1).result as u8;
            let offset = kernel.pci_config_read(function, at + 8, 4).result as u32;
            match kind {
                CFG_COMMON => windows.common = Some((bar, offset)),
                CFG_DEVICE => windows.device = Some((bar, offset)),
                CFG_ISR => windows.isr = Some((bar, offset)),
                CFG_NOTIFY => {
                    let multiplier = kernel.pci_config_read(function, at + 16, 4).result as u32;
                    windows.notify = Some((bar, offset, multiplier));
                }
                _ => {}
            }
        }
        at = (head >> 8) & 0xFC;
    }
    Some(windows)
}

fn map_bar(kernel: &mut Kernel, function: &CapabilityHandle, bar: u8) -> Option<*mut u8> {
    let mut region = CapabilityHandle::empty();
    let mut base = 0u64;
    if kernel
        .pci_bar_region(function, u64::from(bar), &mut region)
        .errno
        != 0
        || kernel.region_map(&region, &mut base).errno != 0
    {
        return None;
    }
    Some(base as *mut u8)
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
        // SAFETY: `notify` is the queue's doorbell inside the notify window.
        unsafe { write_volatile(self.notify, 0) };
        let memory = self.memory.virtual_base;
        let seen = self.used;
        let isr = self.isr;
        let answered = self.completions.until(
            kernel,
            || {
                // SAFETY: the used ring starts at `USED_AT`: flags, then the index.
                unsafe { read_volatile(memory.add(USED_AT + 2).cast::<u16>()) != seen }
            },
            || {
                if let Some(isr) = isr {
                    // SAFETY: the ISR window is one byte of the device's registers; a read clears it.
                    let _ = unsafe { read_volatile(isr) };
                }
            },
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
        let command = kernel.pci_config_read(function, COMMAND, 2);
        if command.errno != 0
            || kernel
                .pci_config_write(function, COMMAND, 2, command.result as u64 | COMMAND_MASTER)
                .errno
                != 0
        {
            return Err(b"bus mastering was refused");
        }
        let Some(completions) = Completions::open(kernel, function) else {
            return Err(b"no interrupt for the device");
        };
        let Some(windows) = find_windows(kernel, function) else {
            return Err(b"no capability list");
        };
        let (Some(common), Some(notify), Some(device)) =
            (windows.common, windows.notify, windows.device)
        else {
            return Err(b"the device has no modern transport");
        };
        let (Some(common_bar), Some(notify_bar), Some(device_bar)) = (
            map_bar(kernel, function, common.0),
            map_bar(kernel, function, notify.0),
            map_bar(kernel, function, device.0),
        ) else {
            return Err(b"registers did not map");
        };
        let isr = windows.isr.and_then(|(bar, offset)| {
            // SAFETY: the offset lies inside the BAR the capability named.
            map_bar(kernel, function, bar)
                .map(|base| unsafe { base.add(offset as usize) }.cast_const())
        });
        // SAFETY: each offset lies inside the BAR the capability named.
        let (common, device_window, notify_base) = unsafe {
            (
                Window {
                    base: common_bar.add(common.1 as usize),
                },
                Window {
                    base: device_bar.add(device.1 as usize),
                },
                notify_bar.add(notify.1 as usize),
            )
        };
        common.write8(DEVICE_STATUS, 0);
        common.write8(DEVICE_STATUS, STATUS_ACKNOWLEDGE);
        common.write8(DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        common.write32(DEVICE_FEATURE_SELECT, 0);
        let low = common.read32(DEVICE_FEATURE);
        common.write32(DEVICE_FEATURE_SELECT, 1);
        if common.read32(DEVICE_FEATURE) & FEATURE_VERSION_1_HIGH == 0 {
            return Err(b"the device is not virtio 1");
        }
        let flush = low & FEATURE_FLUSH != 0;
        common.write32(DRIVER_FEATURE_SELECT, 0);
        common.write32(DRIVER_FEATURE, if flush { FEATURE_FLUSH } else { 0 });
        common.write32(DRIVER_FEATURE_SELECT, 1);
        common.write32(DRIVER_FEATURE, FEATURE_VERSION_1_HIGH);
        common.write8(
            DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
        );
        if common.read8(DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err(b"the device refused the features");
        }
        let Some(memory) = dma(kernel, function, DMA_BYTES) else {
            return Err(b"dma memory was refused");
        };
        // SAFETY: the allocation is `DMA_BYTES` long.
        unsafe { write_bytes(memory.virtual_base, 0, DATA_AT) };
        common.write16(QUEUE_SELECT, 0);
        if common.read16(QUEUE_SIZE) < QUEUE_ENTRIES {
            return Err(b"the queue is too small");
        }
        common.write16(QUEUE_SIZE, QUEUE_ENTRIES);
        common.write16(MSIX_CONFIG, NO_VECTOR);
        common.write16(QUEUE_MSIX_VECTOR, 0);
        common.write64(QUEUE_DESC, memory.device);
        common.write64(QUEUE_DRIVER, memory.device + AVAIL_AT as u64);
        common.write64(QUEUE_DEVICE, memory.device + USED_AT as u64);
        let notify_offset = usize::from(common.read16(QUEUE_NOTIFY_OFF));
        common.write16(QUEUE_ENABLE, 1);
        common.write8(
            DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
        let capacity = device_window.read64(0);
        if capacity == 0 {
            return Err(b"the disk reports no capacity");
        }
        // SAFETY: the doorbell lies inside the notify window.
        let notify = unsafe { notify_base.add(notify_offset * notify.2 as usize) }.cast::<u16>();
        let mut block = Self {
            notify,
            isr,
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

    fn registered(&mut self, kernel: &mut Kernel, provider: &CapabilityHandle, _adopted: bool) {
        if !self.bench {
            return;
        }
        // SAFETY: the bench thread does not exist yet, so this is the only access.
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
