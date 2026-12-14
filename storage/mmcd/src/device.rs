//! The microSD slot as a blockport disk. Bring-up is refusal-first: the clock gates and the card
//! supply are checked before the MSDC registers are touched, and a refusal names the missing fact.

use crate::msdc::host::{self, Port};
use crate::power::{CARD_RAILS, supply_on};
use crate::refusal::Refusal;
use crate::sd::{self, BLOCK_LEN, Card};
use artery_abi::block_provider::{BlockProviderInfo, BlockRequest, OP_READ, OP_WRITE};
use artery_abi::capability::{CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::capability_service_connector;
use artery_abi::wait::{CapabilityHandle, WaitEvent};
use artery_program::dma::{Dma, dma, set_dma_budget};
use artery_program::line::{Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, require};
use blockport::driver::Disk;
use core::ptr::copy_nonoverlapping;
use core::slice::from_raw_parts_mut;
use dtirq::Interrupt;
use powerport::client::{exchange, open_session};
use powerport::message::Request;

const BLOCK: usize = BLOCK_LEN as usize;
const ERRNO_IO: i32 = -5;

pub struct Block {
    console: CapabilityHandle,
    window: CapabilityHandle,
    interrupt: Interrupt,
    memory: Dma,
    card: Card,
}

/// The host registers and the interrupt for one call, through the kernel that owns them.
struct Bus<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
    interrupt: &'a Interrupt,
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
}

/// The four gates in `clock::GATES` are requested from clockd over the endpoint the manifest grants.
/// The request is not wired until clockd is on main, so the gates are refused here and the slot is
/// not touched.
fn clock_gates() -> Result<(), Refusal> {
    Err(Refusal::ClockGatesNotGranted)
}

/// The first connector slot, which the supervisor wires to the power service.
const POWER_CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};

/// Asks powerd for the card rails in order. A rail that does not come on turns off the rails before
/// it, so a refused card leaves no supply on.
fn card_power(kernel: &mut Kernel, power: &CapabilityHandle) -> Result<(), Refusal> {
    let session = open_session(kernel, power).ok_or(Refusal::CardPowerNotProven)?;
    for (index, rail) in CARD_RAILS.iter().enumerate() {
        let reply = exchange(
            kernel,
            &session,
            Request::Set {
                rail: *rail,
                on: true,
            },
        );
        if let Err(refusal) = supply_on(*rail, reply) {
            for done in CARD_RAILS[..index].iter().rev() {
                let _ = exchange(
                    kernel,
                    &session,
                    Request::Set {
                        rail: *done,
                        on: false,
                    },
                );
            }
            return Err(refusal);
        }
    }
    Ok(())
}

fn describe(error: sd::Error) -> &'static [u8] {
    match error {
        sd::Error::Host(host::Error::Refused) => b"register or memory access refused",
        sd::Error::Host(host::Error::Busy) => b"the host stayed busy",
        sd::Error::Host(host::Error::Timeout) => b"command timed out",
        sd::Error::Host(host::Error::Interrupt) => b"interrupt wait failed",
        sd::Error::Host(host::Error::Crc) => b"CRC error on the bus",
        sd::Error::CardStatus(_) => b"card reported an error status",
        sd::Error::Voltage => b"card did not echo the voltage check",
        sd::Error::Csd => b"CSD names a size the driver does not parse",
        sd::Error::Address => b"block address past the end of the card",
    }
}

fn report(kernel: &mut Kernel, console: &CapabilityHandle, error: sd::Error) -> &'static [u8] {
    let reason = describe(error);
    write(
        kernel,
        *console,
        &[Part::Text(b"mmcd: "), Part::Text(reason), Part::Text(b"\n")],
    );
    reason
}

impl Disk for Block {
    const NAME: &'static [u8] = b"mmcd";

    fn open(
        kernel: &mut Kernel,
        _function: Option<&CapabilityHandle>,
    ) -> Result<(Self, BlockProviderInfo), &'static [u8]> {
        if let Err(refusal) = clock_gates() {
            return Err(refusal.reason().as_bytes());
        }
        let console = require(kernel, CAPABILITY_CONSOLE);
        let power = require(kernel, POWER_CONNECTOR);
        if let Err(refusal) = card_power(kernel, &power) {
            return Err(refusal.reason().as_bytes());
        }
        let window = require(kernel, CAPABILITY_DT_REGION_1);
        let authority = require(kernel, CAPABILITY_DT_IRQ_FIRST);
        let Some(interrupt) = Interrupt::open(kernel, &authority) else {
            return Err(b"the slot interrupt was refused");
        };
        set_dma_budget(kernel, &window, 0, BLOCK);
        let Some(memory) = dma(kernel, &window, 0, BLOCK) else {
            return Err(b"dma memory was refused");
        };
        let mut bus = Bus {
            kernel,
            window: &window,
            interrupt: &interrupt,
        };
        if host::reset(&mut bus).is_err() {
            return Err(b"MSDC reset did not complete");
        }
        let card = match sd::init(&mut bus) {
            Ok(card) => card,
            Err(error) => return Err(report(kernel, &console, error)),
        };
        let info = BlockProviderInfo {
            block_size: BLOCK_LEN,
            block_count: card.blocks,
            max_transfer_blocks: 1,
            queue_depth: 1,
            slot_bytes: BLOCK_LEN,
            ..BlockProviderInfo::zeroed()
        };
        Ok((
            Self {
                console,
                window,
                interrupt,
                memory,
                card,
            },
            info,
        ))
    }

    fn execute(&mut self, kernel: &mut Kernel, request: &BlockRequest, slot: &mut [u8]) -> i32 {
        let mut bus = Bus {
            kernel,
            window: &self.window,
            interrupt: &self.interrupt,
        };
        for index in 0..request.blocks as usize {
            let lba = request.lba + index as u64;
            let at = index * BLOCK;
            let outcome = match request.op {
                OP_READ => {
                    sd::read_block(&mut bus, &self.card, lba, self.memory.device).map(|()| {
                        // SAFETY: the controller has finished the DMA into the one-block buffer, and
                        // the slot holds `request.blocks` blocks, so the block at `at` fits.
                        unsafe {
                            copy_nonoverlapping(
                                self.memory.virtual_base,
                                slot[at..].as_mut_ptr(),
                                BLOCK,
                            );
                        }
                    })
                }
                OP_WRITE => {
                    // SAFETY: the one-block DMA buffer belongs to this call until the command
                    // returns, and no other reference to it exists.
                    let buffer = unsafe { from_raw_parts_mut(self.memory.virtual_base, BLOCK) };
                    buffer.copy_from_slice(&slot[at..at + BLOCK]);
                    sd::write_block(&mut bus, &self.card, lba, self.memory.device)
                }
                _ => return ERRNO_IO,
            };
            if let Err(error) = outcome {
                report(bus.kernel, &self.console, error);
                return ERRNO_IO;
            }
        }
        0
    }
}
