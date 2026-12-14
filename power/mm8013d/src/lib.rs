#![cfg_attr(not(test), no_std)]

pub mod decode;
pub mod sample;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::sample::{Gauge, Sample, sample};
use artery_abi::capability::{CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use controlport::channel::send_service;
use mtki2c::master::{Error as BusError, Master, Registers};
use mtki2c::timing::{self, Timing};

/// Main clock of the I2C host, in hertz. 26 MHz is assumed until the clock tree of the MT6897 is
/// read on the device.
const SOURCE_HZ: u32 = 26_000_000;
/// Standard mode, the speed the gauge is wired for.
const BUS_HZ: u32 = 400_000;
const GAUGE_ADDRESS: u8 = 0x55;
/// Clock gate block of the controller: the set and status registers, and the bit of I2C7.
const GATE_SET: u32 = 0xe08;
const GATE_STATUS: u32 = 0xe00;
const I2C7_GATE: u32 = 1 << 2;
/// The gauge is not read again sooner than this after a read, and a read waits this long before
/// it starts, as the vendor driver does.
const BEFORE_READ_MS: u64 = 4;
const AFTER_READ_MS: u64 = 1;
const POLL_MS: u64 = 5000;
const EXIT_GATE: i32 = 30;
const EXIT_BUS_NOT_STARTED: i32 = 31;
const EXIT_NOT_LISTENING: i32 = 32;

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

/// The gauge on its controller. A read builds the host master over the window, so the kernel is
/// borrowed only for the transfer and the pauses around it.
struct Fuel<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
    timing: Timing,
}

impl Gauge for Fuel<'_> {
    type Error = BusError;

    fn read_word(&mut self, register: u8) -> Result<u16, BusError> {
        self.kernel.wait_ms(BEFORE_READ_MS);
        let mut bytes = [0u8; 2];
        let outcome = {
            let mut master = Master::new(
                Region {
                    kernel: &mut *self.kernel,
                    window: self.window,
                },
                clock,
                self.timing,
            );
            master.write_read(GAUGE_ADDRESS, &[register], &mut bytes)
        };
        self.kernel.wait_ms(AFTER_READ_MS);
        outcome.map(|()| u16::from_le_bytes(bytes))
    }
}

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8], status: i32) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, status)
}

/// Sets the clock gate of I2C7 and reads the status back.
fn open_gate(kernel: &mut Kernel, gates: &CapabilityHandle) -> bool {
    let mut region = Region {
        kernel,
        window: gates,
    };
    region.put(GATE_SET, I2C7_GATE) && region.get(GATE_STATUS).is_some_and(|s| s & I2C7_GATE != 0)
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

fn report_sample(kernel: &mut Kernel, console: CapabilityHandle, sample: Sample) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"mm8013d: capacity "),
            Part::Number(u32::from(sample.capacity_percent)),
            Part::Text(b"% state of charge raw "),
            Part::Number(u32::from(sample.state_of_charge_raw)),
            Part::Text(b" voltage raw "),
            Part::Number(u32::from(sample.voltage_raw)),
            Part::Text(b" temperature raw "),
            Part::Number(u32::from(sample.temperature_raw)),
            Part::Text(b" current average "),
            Part::Text(if sample.current_average < 0 {
                b"-"
            } else {
                b""
            }),
            Part::Number(u32::from(sample.current_average.unsigned_abs())),
            Part::Text(b" current now "),
            Part::Text(if sample.current_now < 0 { b"-" } else { b"" }),
            Part::Number(u32::from(sample.current_now.unsigned_abs())),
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
            b"mm8013d: the I2C7 clock gate did not open\n",
            EXIT_GATE,
        );
    }
    let Some(timing) = timing::for_speed(SOURCE_HZ, BUS_HZ) else {
        fail(
            &mut kernel,
            console,
            b"mm8013d: no divider reaches the bus speed\n",
            EXIT_BUS_NOT_STARTED,
        );
    };
    let started = Master::new(
        Region {
            kernel: &mut kernel,
            window: &window,
        },
        clock,
        timing,
    )
    .start();
    if started.is_err() {
        fail(
            &mut kernel,
            console,
            b"mm8013d: the I2C host did not start\n",
            EXIT_BUS_NOT_STARTED,
        );
    }

    let mut announced = false;
    let mut failing = false;
    loop {
        let outcome = sample(&mut Fuel {
            kernel: &mut kernel,
            window: &window,
            timing,
        });
        match outcome {
            Ok(now) => {
                failing = false;
                report_sample(&mut kernel, console, now);
            }
            Err(error) => {
                if !failing {
                    write(
                        &mut kernel,
                        console,
                        &[
                            Part::Text(b"mm8013d: read failed: "),
                            Part::Text(bus_error_name(error)),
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
                    b"mm8013d: nothing was listening for readiness\n",
                    EXIT_NOT_LISTENING,
                );
            }
            announced = true;
        }
        let _ = kernel.wait_ms(POLL_MS);
    }
}
