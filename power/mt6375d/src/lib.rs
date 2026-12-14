#![cfg_attr(not(test), no_std)]

pub mod bus;
pub mod decode;
pub mod sample;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::bus::{Bus, Fault};
use crate::decode::Attachment;
use crate::sample::{Sample, sample};
use artery_abi::capability::{CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use controlport::channel::send_service;
use mtki2c::master::{Error as BusError, Master, Registers};
use mtki2c::timing;

/// Main clock of the I2C host, in hertz. 26 MHz is assumed until the clock tree of the MT6897 is
/// read on the device. The bus runs at the speed the timing gives for this clock, so a clock
/// faster than assumed makes the bus faster than `BUS_HZ`.
const SOURCE_HZ: u32 = 26_000_000;
/// Standard mode. The driver only reads, so it runs the slowest bus speed the MT6375 supports.
const BUS_HZ: u32 = 100_000;
/// Clock gate block of the controller: the set and status registers, and the bit of I2C5.
const GATE_SET: u32 = 0xe08;
const GATE_STATUS: u32 = 0xe00;
const I2C5_GATE: u32 = 1 << 1;
const POLL_MS: u64 = 5000;
/// Exit statuses: the clock gate did not open, the bus did not start, or nothing listened for
/// readiness.
const EXIT_GATE: i32 = 20;
const EXIT_BUS_NOT_STARTED: i32 = 21;
const EXIT_NOT_LISTENING: i32 = 22;

struct Region<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl Registers for Region<'_> {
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
}

/// The MT6375 client reads of one sample, on the controller window.
struct Controller<'a> {
    master: Master<Region<'a>, fn() -> u64>,
}

impl Bus for Controller<'_> {
    type Error = BusError;

    fn read(&mut self, client: u8, offset: u8, out: &mut [u8]) -> Result<(), BusError> {
        self.master.write_read(client, &[offset], out)
    }
}

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

fn controller<'a>(
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
    timing: timing::Timing,
) -> Controller<'a> {
    Controller {
        master: Master::new(Region { kernel, window }, clock, timing),
    }
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8], status: i32) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, status)
}

/// Sets the clock gate of I2C5 and reads the status back. The gate is idempotent, so a gate the
/// bootloader already opened is left open.
fn open_gate(kernel: &mut Kernel, gates: &CapabilityHandle) -> bool {
    let mut region = Region {
        kernel,
        window: gates,
    };
    region.put(GATE_SET, I2C5_GATE) && region.get(GATE_STATUS).is_some_and(|s| s & I2C5_GATE != 0)
}

fn bus_error_name(error: BusError) -> &'static [u8] {
    match error {
        BusError::Length => b"length",
        BusError::Register => b"register",
        BusError::Nack => b"no acknowledge",
        BusError::ArbLost => b"arbitration lost",
        BusError::Timeout => b"timeout",
    }
}

fn read_error_name(fault: Fault<BusError>) -> &'static [u8] {
    match fault {
        Fault::Page(_) => b"page without a client",
        Fault::Bus(error) => bus_error_name(error),
    }
}

fn attachment_name(attachment: Attachment) -> &'static [u8] {
    match attachment {
        Attachment::None => b"none",
        Attachment::Normal => b"normal",
        Attachment::Flipped => b"flipped",
        Attachment::Both => b"both wires",
    }
}

fn report_sample(kernel: &mut Kernel, console: CapabilityHandle, sample: Sample) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"mt6375d: revision "),
            Part::Number(u32::from(sample.chip_revision.unwrap_or(u8::MAX))),
            Part::Text(b" tcpc "),
            Part::Text(if sample.tcpc { b"yes" } else { b"no" }),
            Part::Text(b" cc1 "),
            Part::Number(u32::from(sample.cc1)),
            Part::Text(b" cc2 "),
            Part::Number(u32::from(sample.cc2)),
            Part::Text(b" cable "),
            Part::Text(attachment_name(sample.attachment)),
            Part::Text(b" vbus "),
            Part::Number(sample.vbus_mv),
            Part::Text(b" mV power ready "),
            Part::Text(if sample.power_ready { b"yes" } else { b"no" }),
            Part::Text(b" charger ic "),
            Part::Number(u32::from(sample.ic_state)),
            Part::Text(b" port "),
            Part::Number(u32::from(sample.port_type)),
            Part::Text(b" vendor status "),
            Part::Number(u32::from(sample.vendor_status)),
            Part::Text(b"\n"),
        ],
    );
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let gates = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);

    if !open_gate(&mut kernel, &gates) {
        fail(
            &mut kernel,
            console,
            b"mt6375d: the I2C5 clock gate did not open\n",
            EXIT_GATE,
        );
    }
    let Some(timing) = timing::for_speed(SOURCE_HZ, BUS_HZ) else {
        fail(
            &mut kernel,
            console,
            b"mt6375d: no divider reaches the bus speed\n",
            EXIT_BUS_NOT_STARTED,
        );
    };
    if controller(&mut kernel, &window, timing)
        .master
        .start()
        .is_err()
    {
        fail(
            &mut kernel,
            console,
            b"mt6375d: the I2C host did not start\n",
            EXIT_BUS_NOT_STARTED,
        );
    }

    let mut announced = false;
    let mut last: Option<Sample> = None;
    let mut failing = false;
    loop {
        let outcome = sample(&mut controller(&mut kernel, &window, timing));
        match outcome {
            Ok(now) => {
                failing = false;
                if last != Some(now) {
                    report_sample(&mut kernel, console, now);
                    last = Some(now);
                }
            }
            Err(fault) => {
                if !failing {
                    write(
                        &mut kernel,
                        console,
                        &[
                            Part::Text(b"mt6375d: read failed: "),
                            Part::Text(read_error_name(fault)),
                            Part::Text(b"\n"),
                        ],
                    );
                }
                failing = true;
            }
        }
        if !announced {
            if !send_service(&mut kernel, &control, &ServiceMessage::ready()) {
                fail(
                    &mut kernel,
                    console,
                    b"mt6375d: nothing was listening for readiness\n",
                    EXIT_NOT_LISTENING,
                );
            }
            announced = true;
        }
        let _ = kernel.wait_ms(POLL_MS);
    }
}
