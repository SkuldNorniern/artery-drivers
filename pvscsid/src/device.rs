use artery_abi::block_provider::{
    BlockProviderInfo, BlockRequest, FLAG_FLUSH, IDENTITY_BYTES, OP_FLUSH, OP_READ, OP_WRITE,
};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use artery_program::dma::{Dma, dma};
use blockport::driver::Disk;
use blockport::irq::Completions;
use core::ptr::{copy_nonoverlapping, read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{Ordering, fence};

const COMMAND: u64 = 0x04;
const COMMAND_MASTER: u64 = 1 << 2;
const BAR: u64 = 0;

const REG_COMMAND: usize = 0x0;
const REG_COMMAND_DATA: usize = 0x4;
const REG_INTR_STATUS: usize = 0x100c;
const REG_INTR_MASK: usize = 0x2010;
const INTR_COMPLETION: u32 = 0b11;
const REG_KICK_NON_RW_IO: usize = 0x3014;
const REG_KICK_RW_IO: usize = 0x4018;

const CMD_ADAPTER_RESET: u32 = 1;
const CMD_SETUP_RINGS: u32 = 3;

const PAGE: usize = 4096;
const STATE_AT: usize = 0;
const REQUEST_AT: usize = PAGE;
const COMPLETE_AT: usize = 2 * PAGE;
const DATA_AT: usize = 3 * PAGE;
const DATA_BYTES: usize = 65536;
const SENSE_AT: usize = DATA_AT + DATA_BYTES;
const SENSE_BYTES: usize = 256;
const DMA_BYTES: usize = SENSE_AT + PAGE;

const REQ_PROD: usize = 0;
const REQ_LOG2: usize = 8;
const CMP_PROD: usize = 12;
const CMP_CONS: usize = 16;
const CMP_LOG2: usize = 20;

const REQUEST_STRIDE: usize = 128;
const COMPLETE_STRIDE: usize = 32;
const FLAG_TO_HOST: u32 = 1 << 3;
const FLAG_TO_DEVICE: u32 = 1 << 4;
const FLAG_NONE: u32 = 1 << 2;
const SIMPLE_QUEUE_TAG: u8 = 0x20;
const CONTEXT: u64 = 1;

const ERRNO_IO: i32 = -5;
const READY_ATTEMPTS: u32 = 5;

const READ_16: u8 = 0x88;
const WRITE_16: u8 = 0x8A;
const SYNCHRONIZE_CACHE_10: u8 = 0x35;
const SERVICE_ACTION_IN_16: u8 = 0x9E;
const READ_CAPACITY_16: u8 = 0x10;
const INQUIRY: u8 = 0x12;

/// The first command after a reset answers UNIT ATTENTION, so the disk is asked if it is ready
/// until it says so.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    None,
    ToHost,
    ToDevice,
}

pub struct Adapter {
    registers: *mut u8,
    completions: Completions,
    memory: Dma,
    produced: u32,
    consumed: u32,
    request_mask: u32,
    complete_mask: u32,
    block_size: usize,
}

impl Adapter {
    fn write(&self, offset: usize, value: u32) {
        // SAFETY: `registers` maps BAR0 and every offset used here lies inside it.
        unsafe {
            self.registers
                .add(offset)
                .cast::<u32>()
                .write_volatile(value)
        }
    }

    fn state(&self, offset: usize) -> u32 {
        // SAFETY: the state page is the first page of the DMA allocation.
        unsafe {
            read_volatile(
                self.memory
                    .virtual_base
                    .add(STATE_AT + offset)
                    .cast::<u32>(),
            )
        }
    }

    fn set_state(&self, offset: usize, value: u32) {
        // SAFETY: as `state`.
        unsafe {
            write_volatile(
                self.memory
                    .virtual_base
                    .add(STATE_AT + offset)
                    .cast::<u32>(),
                value,
            );
        }
    }

    fn command(&self, command: u32, words: &[u32]) {
        self.write(REG_COMMAND, command);
        for word in words {
            self.write(REG_COMMAND_DATA, *word);
        }
    }

    fn setup_rings(&self) {
        let mut words = [0u32; 2 + 2 + 32 * 2 * 2];
        words[0] = 1;
        words[1] = 1;
        let state = (self.memory.device + STATE_AT as u64) / PAGE as u64;
        words[2] = state as u32;
        words[3] = (state >> 32) as u32;
        let request = (self.memory.device + REQUEST_AT as u64) / PAGE as u64;
        words[4] = request as u32;
        words[5] = (request >> 32) as u32;
        let complete = (self.memory.device + COMPLETE_AT as u64) / PAGE as u64;
        words[4 + 64] = complete as u32;
        words[5 + 64] = (complete >> 32) as u32;
        self.command(CMD_SETUP_RINGS, &words);
    }

    /// Runs one command to completion. The adapter takes one command at a time here, so the
    /// request ring never holds more than one descriptor and the completion is the next entry.
    fn scsi(
        &mut self,
        kernel: &mut Kernel,
        cdb: &[u8],
        direction: Direction,
        data_bytes: usize,
    ) -> bool {
        let slot = (self.produced & self.request_mask) as usize;
        // SAFETY: the request ring is the second DMA page and `slot` is below its entry count.
        let descriptor = unsafe {
            let descriptor = self
                .memory
                .virtual_base
                .add(REQUEST_AT + slot * REQUEST_STRIDE);
            write_bytes(descriptor, 0, REQUEST_STRIDE);
            descriptor
        };
        let device = self.memory.device;
        let words = [
            CONTEXT,
            device + DATA_AT as u64,
            data_bytes as u64,
            device + SENSE_AT as u64,
        ];
        // SAFETY: the descriptor is 128 bytes and every write below stays inside it.
        unsafe {
            for (index, word) in words.iter().enumerate() {
                descriptor
                    .add(index * 8)
                    .cast::<u64>()
                    .write_unaligned(*word);
            }
            descriptor
                .add(32)
                .cast::<u32>()
                .write_unaligned(SENSE_BYTES as u32);
            let flags = match direction {
                Direction::None => FLAG_NONE,
                Direction::ToHost => FLAG_TO_HOST,
                Direction::ToDevice => FLAG_TO_DEVICE,
            };
            descriptor.add(36).cast::<u32>().write_unaligned(flags);
            copy_nonoverlapping(cdb.as_ptr(), descriptor.add(40), cdb.len());
            descriptor.add(56).write(cdb.len() as u8);
            descriptor.add(65).write(SIMPLE_QUEUE_TAG);
        }
        fence(Ordering::SeqCst);
        self.produced = self.produced.wrapping_add(1);
        self.set_state(REQ_PROD, self.produced);
        fence(Ordering::SeqCst);
        self.write(
            if direction == Direction::None {
                REG_KICK_NON_RW_IO
            } else {
                REG_KICK_RW_IO
            },
            0,
        );
        let state = self.memory.virtual_base;
        let consumed = self.consumed;
        let registers = self.registers;
        let answered = self.completions.until(
            kernel,
            || {
                // SAFETY: the state page is the first page of the DMA allocation.
                unsafe { read_volatile(state.add(STATE_AT + CMP_PROD).cast::<u32>()) != consumed }
            },
            || {
                // SAFETY: both registers lie inside BAR0; the status is cleared by writing back what was read.
                unsafe {
                    let status = registers.add(REG_INTR_STATUS).cast::<u32>();
                    status.write_volatile(status.read_volatile());
                }
            },
        );
        if !answered {
            return false;
        }
        fence(Ordering::SeqCst);
        let at = (self.consumed & self.complete_mask) as usize;
        // SAFETY: the completion ring is the third DMA page and `at` is below its entry count.
        let (context, host, scsi) = unsafe {
            let entry = self
                .memory
                .virtual_base
                .add(COMPLETE_AT + at * COMPLETE_STRIDE);
            (
                entry.cast::<u64>().read_unaligned(),
                entry.add(20).cast::<u16>().read_unaligned(),
                entry.add(22).cast::<u16>().read_unaligned(),
            )
        };
        self.consumed = self.consumed.wrapping_add(1);
        self.set_state(CMP_CONS, self.consumed);
        context == CONTEXT && host == 0 && scsi == 0
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: the data area follows the ring pages inside the allocation.
        unsafe { self.memory.virtual_base.add(DATA_AT) }
    }

    fn read_capacity(&mut self, kernel: &mut Kernel) -> Option<(u64, u32)> {
        let mut cdb = [0u8; 16];
        cdb[0] = SERVICE_ACTION_IN_16;
        cdb[1] = READ_CAPACITY_16;
        cdb[10..14].copy_from_slice(&32u32.to_be_bytes());
        if !self.scsi(kernel, &cdb, Direction::ToHost, 32) {
            return None;
        }
        let mut answer = [0u8; 12];
        // SAFETY: the data area holds the 32 bytes the command returned.
        unsafe { copy_nonoverlapping(self.data(), answer.as_mut_ptr(), answer.len()) };
        let last = u64::from_be_bytes(answer[..8].try_into().ok()?);
        let size = u32::from_be_bytes(answer[8..12].try_into().ok()?);
        Some((last.checked_add(1)?, size))
    }

    fn identity(&mut self, kernel: &mut Kernel) -> [u8; IDENTITY_BYTES] {
        let mut identity = [0u8; IDENTITY_BYTES];
        let mut cdb = [0u8; 6];
        cdb[0] = INQUIRY;
        cdb[1] = 1;
        cdb[2] = 0x80;
        cdb[4] = 64;
        let mut from = None;
        if self.scsi(kernel, &cdb, Direction::ToHost, 64) {
            let mut page = [0u8; 64];
            // SAFETY: the data area holds the page the command returned.
            unsafe { copy_nonoverlapping(self.data(), page.as_mut_ptr(), page.len()) };
            let length = usize::from(page[3]).min(page.len() - 4);
            if length > 0 {
                from = Some((page, 4usize, length));
            }
        }
        if from.is_none() {
            cdb[1] = 0;
            cdb[2] = 0;
            if self.scsi(kernel, &cdb, Direction::ToHost, 64) {
                let mut page = [0u8; 64];
                // SAFETY: as above.
                unsafe { copy_nonoverlapping(self.data(), page.as_mut_ptr(), page.len()) };
                from = Some((page, 8usize, 28usize));
            }
        }
        if let Some((page, start, length)) = from {
            let take = length.min(IDENTITY_BYTES);
            identity[..take].copy_from_slice(&page[start..start + take]);
        }
        identity
    }
}

impl Disk for Adapter {
    const NAME: &'static [u8] = b"pvscsid";

    fn open(
        kernel: &mut Kernel,
        function: Option<&CapabilityHandle>,
    ) -> Result<(Self, BlockProviderInfo), &'static [u8]> {
        let function = function.ok_or(b"no PCI function granted".as_slice())?;
        let mut region = CapabilityHandle::empty();
        let mut base = 0u64;
        if kernel.pci_bar_region(function, BAR, &mut region).errno != 0
            || kernel.region_map(&region, &mut base).errno != 0
        {
            return Err(b"registers did not map");
        }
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
            return Err(b"no interrupt for the adapter");
        };
        let Some(memory) = dma(kernel, function, DMA_BYTES) else {
            return Err(b"dma memory was refused");
        };
        // SAFETY: the allocation is `DMA_BYTES` long.
        unsafe { write_bytes(memory.virtual_base, 0, DATA_AT) };
        let mut adapter = Self {
            registers: base as *mut u8,
            completions,
            memory,
            produced: 0,
            consumed: 0,
            request_mask: 0,
            complete_mask: 0,
            block_size: 0,
        };
        adapter.command(CMD_ADAPTER_RESET, &[]);
        let _ = kernel.wait_ms(10);
        adapter.setup_rings();
        adapter.write(REG_INTR_MASK, INTR_COMPLETION);
        let request_log2 = adapter.state(REQ_LOG2);
        let complete_log2 = adapter.state(CMP_LOG2);
        if request_log2 == 0 || complete_log2 == 0 || request_log2 > 16 || complete_log2 > 16 {
            return Err(b"the adapter refused its rings");
        }
        adapter.request_mask = (1u32 << request_log2) - 1;
        adapter.complete_mask = (1u32 << complete_log2) - 1;
        let mut ready = false;
        for _ in 0..READY_ATTEMPTS {
            if adapter.scsi(kernel, &[0u8; 6], Direction::None, 0) {
                ready = true;
                break;
            }
        }
        if !ready {
            return Err(b"the disk did not become ready");
        }
        let Some((blocks, size)) = adapter.read_capacity(kernel) else {
            return Err(b"no disk answered at target 0");
        };
        if !size.is_power_of_two() || !(512..=4096).contains(&size) {
            return Err(b"the disk's block size is unsupported");
        }
        adapter.block_size = size as usize;
        let identity = adapter.identity(kernel);
        let info = BlockProviderInfo {
            block_size: size,
            flags: FLAG_FLUSH,
            block_count: blocks,
            max_transfer_blocks: DATA_BYTES as u32 / size,
            queue_depth: 8,
            slot_bytes: DATA_BYTES as u32,
            identity,
            ..BlockProviderInfo::zeroed()
        };
        Ok((adapter, info))
    }

    fn execute(&mut self, kernel: &mut Kernel, request: &BlockRequest, slot: &mut [u8]) -> i32 {
        let bytes = request.blocks as usize * self.block_size;
        let mut cdb = [0u8; 16];
        let (direction, length) = match request.op {
            OP_READ | OP_WRITE => {
                cdb[0] = if request.op == OP_READ {
                    READ_16
                } else {
                    WRITE_16
                };
                cdb[2..10].copy_from_slice(&request.lba.to_be_bytes());
                cdb[10..14].copy_from_slice(&request.blocks.to_be_bytes());
                if request.op == OP_WRITE {
                    // SAFETY: `request_fits` bounded `bytes` by the slot, which is the data area's size.
                    unsafe { copy_nonoverlapping(slot.as_ptr(), self.data(), bytes) };
                    (Direction::ToDevice, bytes)
                } else {
                    (Direction::ToHost, bytes)
                }
            }
            OP_FLUSH => {
                cdb[0] = SYNCHRONIZE_CACHE_10;
                (Direction::None, 0)
            }
            _ => return ERRNO_IO,
        };
        let cdb_len = if request.op == OP_FLUSH { 10 } else { 16 };
        if !self.scsi(kernel, &cdb[..cdb_len], direction, length) {
            return ERRNO_IO;
        }
        if request.op == OP_READ {
            // SAFETY: as above, and the adapter filled `bytes` of the data area.
            unsafe { copy_nonoverlapping(self.data(), slot.as_mut_ptr(), bytes) };
        }
        0
    }
}
