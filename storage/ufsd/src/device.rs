use crate::irq::Interrupt;
use artery_abi::block_provider::{
    BlockProviderInfo, BlockRequest, FLAG_FLUSH, IDENTITY_BYTES, OP_FLUSH, OP_READ, OP_WRITE,
};
use artery_abi::capability::{CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::{CapabilityHandle, WaitEvent};
use artery_program::dma::{Dma, dma, set_dma_budget};
use artery_program::line::{Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, require};
use blockport::driver::Disk;
use core::ptr::copy_nonoverlapping;
use core::slice::{from_raw_parts, from_raw_parts_mut};
use ufsd::ufshci::host::{Direction, Error, Port, Transfer, dme_get, execute, start, state};
use ufsd::ufshci::regs::{PA_ACTIVE_RX_DATA_LANES, PA_RX_GEAR};
use ufsd::ufshci::scsi;

/// The data buffer follows the list and command descriptors in the DMA memory.
const DATA_AT: usize = 0x1000;
const DATA_BYTES: usize = 0x10000;
const DMA_BYTES: usize = DATA_AT + DATA_BYTES;
const INQUIRY_BYTES: usize = 36;
const CAPACITY_BYTES: usize = 32;
const ERRNO_IO: i32 = -5;
/// The DT address of the granted controller window, the `dt=` value of the manifest.
const HCI_ADDRESS: u32 = 0x112b_0000;

pub struct Block {
    console: CapabilityHandle,
    window: CapabilityHandle,
    interrupt: Interrupt,
    memory: Dma,
    block_size: u32,
}

/// The controller as the host library sees it for one call: the window, the interrupt and the DMA
/// memory, through the kernel that owns them.
struct Bus<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
    interrupt: &'a Interrupt,
    memory: &'a Dma,
}

impl Port for Bus<'_> {
    fn get(&mut self, offset: u32) -> Option<u32> {
        let reply = self.kernel.region_read(self.window, u64::from(offset), 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn put(&mut self, offset: u32, value: u32) -> bool {
        self.kernel
            .region_write(self.window, u64::from(offset), 4, u64::from(value))
            .status
            == 0
    }

    fn now_ns(&mut self) -> Option<u64> {
        monotonic_ns()
    }

    fn wait(&mut self, timeout_ns: u64) -> bool {
        let mut events = [WaitEvent::empty(); 1];
        let timeout = i64::try_from(timeout_ns).unwrap_or(i64::MAX);
        self.kernel
            .wait_ns(&self.interrupt.wait, &mut events, timeout)
            .status
            == 0
    }

    fn acknowledge(&mut self) -> bool {
        self.kernel
            .interrupt_acknowledge(&self.interrupt.interrupt)
            .status
            == 0
    }

    fn memory(&mut self) -> (u64, &mut [u8]) {
        // SAFETY: `dma` mapped `DMA_BYTES` bytes at `virtual_base` for this driver alone, and the
        // host library uses them only inside one call, while no other call borrows them.
        let bytes = unsafe { from_raw_parts_mut(self.memory.virtual_base, DMA_BYTES) };
        (self.memory.device, bytes)
    }
}

fn describe(error: Error) -> (&'static [u8], u32) {
    match error {
        Error::Refused => (b"register or memory access refused", 0),
        Error::Busy => (b"a command is still in flight", 0),
        Error::Timeout => (b"command timed out", 0),
        Error::Interrupt => (b"interrupt wait failed", 0),
        Error::Controller(bits) => (b"controller raised a fatal error", bits),
        Error::Ocs(status) => (b"overall command status", u32::from(status)),
        Error::Response(response) => (
            b"device response",
            u32::from(response.response) << 8 | u32::from(response.status),
        ),
        Error::Malformed => (b"response UPIU malformed", 0),
        Error::Uic(code) => (b"UIC command result code", u32::from(code)),
    }
}

/// Writes `value` in decimal into `out` and returns the digits.
fn decimal(mut value: u64, out: &mut [u8; 20]) -> &[u8] {
    let mut at = out.len();
    loop {
        at -= 1;
        out[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            return &out[at..];
        }
    }
}

/// Writes `value` as `0x` and eight hex digits into `out` and returns them.
fn hex(value: u32, out: &mut [u8; 10]) -> &[u8] {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out[0] = b'0';
    out[1] = b'x';
    for (index, byte) in out[2..].iter_mut().enumerate() {
        *byte = DIGITS[((value >> (28 - 4 * index)) & 0xF) as usize];
    }
    out
}

impl Block {
    fn bus<'a>(&'a self, kernel: &'a mut Kernel) -> Bus<'a> {
        Bus {
            kernel,
            window: &self.window,
            interrupt: &self.interrupt,
            memory: &self.memory,
        }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: `DATA_AT` lies inside the `DMA_BYTES` allocation.
        unsafe { self.memory.virtual_base.add(DATA_AT) }
    }

    fn data_device(&self) -> u64 {
        self.memory.device + DATA_AT as u64
    }

    /// The reply the last command left in the data buffer.
    fn reply(&self, len: usize) -> &[u8] {
        // SAFETY: the caller reads a reply only after `execute` returned, when the controller
        // no longer writes the buffer, and `len` is at most `DATA_BYTES`.
        unsafe { from_raw_parts(self.data(), len) }
    }

    fn report(&self, kernel: &mut Kernel, error: Error) -> &'static [u8] {
        let (reason, detail) = describe(error);
        write(
            kernel,
            self.console,
            &[
                Part::Text(b"ufs: "),
                Part::Text(reason),
                Part::Text(b" detail "),
                Part::Number(detail),
                Part::Text(b"\n"),
            ],
        );
        reason
    }

    fn run(&self, kernel: &mut Kernel, transfer: &Transfer) -> Result<(), Error> {
        execute(&mut self.bus(kernel), transfer)
    }

    /// Checks that the controller was left operational, starts its list, and reads the logical
    /// unit's identity and capacity.
    fn bring_up(&mut self, kernel: &mut Kernel) -> Result<BlockProviderInfo, &'static [u8]> {
        let host = state(&mut self.bus(kernel)).map_err(|error| self.report(kernel, error))?;
        write(
            kernel,
            self.console,
            &[
                Part::Text(b"ufs: host HCE "),
                Part::Number(host.hce),
                Part::Text(b" HCS "),
                Part::Number(host.hcs),
                Part::Text(b" CAP "),
                Part::Number(host.cap),
                Part::Text(b"\n"),
            ],
        );
        if !host.operational() {
            return Err(b"host controller not operational, stopping");
        }
        start(&mut self.bus(kernel)).map_err(|error| self.report(kernel, error))?;
        let gear = dme_get(&mut self.bus(kernel), PA_RX_GEAR)
            .map_err(|error| self.report(kernel, error))?;
        let lanes = dme_get(&mut self.bus(kernel), PA_ACTIVE_RX_DATA_LANES)
            .map_err(|error| self.report(kernel, error))?;
        if gear == 0 || lanes == 0 {
            return Err(b"UniPro link is not up");
        }
        let mut address = [0u8; 10];
        write(
            kernel,
            self.console,
            &[
                Part::Text(b"ufs: hci "),
                Part::Text(hex(HCI_ADDRESS, &mut address)),
                Part::Text(b" link gear "),
                Part::Number(gear),
                Part::Text(b" lanes "),
                Part::Number(lanes),
                Part::Text(b"\n"),
            ],
        );

        let inquiry = Transfer {
            cdb: scsi::inquiry(INQUIRY_BYTES as u8),
            direction: Direction::FromDevice,
            data: self.data_device(),
            len: INQUIRY_BYTES as u32,
        };
        self.run(kernel, &inquiry)
            .map_err(|error| self.report(kernel, error))?;
        let reply = self.reply(INQUIRY_BYTES);
        if reply[0] & 0x1F != 0 {
            return Err(b"logical unit 0 is not a disk");
        }
        let mut identity = [0u8; IDENTITY_BYTES];
        identity[..24].copy_from_slice(&reply[8..32]);

        let capacity_read = Transfer {
            cdb: scsi::read_capacity16(CAPACITY_BYTES as u32),
            direction: Direction::FromDevice,
            data: self.data_device(),
            len: CAPACITY_BYTES as u32,
        };
        self.run(kernel, &capacity_read)
            .map_err(|error| self.report(kernel, error))?;
        let capacity = scsi::capacity(self.reply(CAPACITY_BYTES))
            .ok_or(b"READ CAPACITY(16) reply is malformed".as_slice())?;
        if capacity.block_size as usize > DATA_BYTES {
            return Err(b"block size is larger than the data buffer");
        }
        self.block_size = capacity.block_size;
        let bytes = capacity.blocks * u64::from(capacity.block_size);
        let mut digits = [0u8; 20];
        write(
            kernel,
            self.console,
            &[
                Part::Text(b"ufs: LUN0 "),
                Part::Text(decimal(bytes, &mut digits)),
                Part::Text(b" bytes\n"),
            ],
        );
        Ok(BlockProviderInfo {
            block_size: capacity.block_size,
            flags: FLAG_FLUSH,
            block_count: capacity.blocks,
            max_transfer_blocks: DATA_BYTES as u32 / capacity.block_size,
            queue_depth: 1,
            slot_bytes: DATA_BYTES as u32,
            identity,
            ..BlockProviderInfo::zeroed()
        })
    }
}

impl Disk for Block {
    const NAME: &'static [u8] = b"ufsd";

    fn open(
        kernel: &mut Kernel,
        _function: Option<&CapabilityHandle>,
    ) -> Result<(Self, BlockProviderInfo), &'static [u8]> {
        let console = require(kernel, CAPABILITY_CONSOLE);
        let window = require(kernel, CAPABILITY_DT_REGION_1);
        let authority = require(kernel, CAPABILITY_DT_IRQ_FIRST);
        let Some(interrupt) = Interrupt::open(kernel, &authority) else {
            return Err(b"the controller interrupt was refused");
        };
        set_dma_budget(kernel, &window, 0, DMA_BYTES);
        let Some(memory) = dma(kernel, &window, 0, DMA_BYTES) else {
            return Err(b"dma memory was refused");
        };
        let mut block = Self {
            console,
            window,
            interrupt,
            memory,
            block_size: 0,
        };
        let info = block.bring_up(kernel)?;
        Ok((block, info))
    }

    fn execute(&mut self, kernel: &mut Kernel, request: &BlockRequest, slot: &mut [u8]) -> i32 {
        let bytes = request.blocks as usize * self.block_size as usize;
        let outcome = match request.op {
            OP_READ => {
                let transfer = Transfer {
                    cdb: scsi::read(request.lba, request.blocks),
                    direction: Direction::FromDevice,
                    data: self.data_device(),
                    len: bytes as u32,
                };
                let done = self.run(kernel, &transfer);
                if done.is_ok() {
                    // SAFETY: `request_fits` bounded `bytes` by the slot, the size of the data buffer.
                    unsafe { copy_nonoverlapping(self.data(), slot.as_mut_ptr(), bytes) };
                }
                done
            }
            OP_WRITE => {
                // SAFETY: as above, the slot holds `bytes` bytes and the data buffer is as large.
                unsafe { copy_nonoverlapping(slot.as_ptr(), self.data(), bytes) };
                let transfer = Transfer {
                    cdb: scsi::write(request.lba, request.blocks),
                    direction: Direction::ToDevice,
                    data: self.data_device(),
                    len: bytes as u32,
                };
                self.run(kernel, &transfer)
            }
            OP_FLUSH => self.run(
                kernel,
                &Transfer {
                    cdb: scsi::synchronize_cache(),
                    direction: Direction::None,
                    data: 0,
                    len: 0,
                },
            ),
            _ => return ERRNO_IO,
        };
        match outcome {
            Ok(()) => 0,
            Err(error) => {
                self.report(kernel, error);
                ERRNO_IO
            }
        }
    }
}
