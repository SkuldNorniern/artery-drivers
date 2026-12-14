#![cfg_attr(not(test), no_std)]

pub mod decode;

#[cfg(target_os = "artery")]
use artery_panic as _;

use core::array;

use crate::decode::Sample;
use artery_abi::capability::{
    CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2, CAPABILITY_DT_REGION_3,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::power::{
    CAPABILITY_POWER_SOURCE, CHARGE_CHARGING, CHARGE_DISCHARGING, CHARGE_FULL, PowerReport,
};
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use controlport::channel::send_service;
use hsi2c::master::{BusPolicy, Error as BusError, Master, Registers};
use hsi2c::register::{CTL, FIFO_STATUS, INT_STATUS, TRANS_STATUS, USI_CON, USI_MODE_I2C};

const GAUGE_ADDRESS: u8 = 0x36;
const CHARGER_ADDRESS: u8 = 0x69;
const GAUGE_STATUS: u8 = 0x00;
const GAUGE_REPSOC: u8 = 0x06;
const GAUGE_VCELL: u8 = 0x09;
const GAUGE_CURRENT: u8 = 0x0A;
const CHARGER_INT_OK: u8 = 0xB2;
const CHARGER_DETAILS_01: u8 = 0xB4;
const POLL_MS: u64 = 5000;
/// Sense resistor of the fuel gauge, from `fuelgauge,fg_resistor = <2>` in the S9 device tree. The
/// DT gives no unit; 10 milliohms per code is assumed here until a TWRP reading confirms it.
const FG_RESISTOR_CODE: u32 = 2;
const FG_RSENSE_MICRO_OHM: u32 = FG_RESISTOR_CODE * 10_000;
/// Exit statuses: the bus did not start, nothing listened for readiness, or the report was refused.
const EXIT_BUS_NOT_STARTED: i32 = 10;
const EXIT_NOT_LISTENING: i32 = 11;
const EXIT_REPORT_REFUSED: i32 = 12;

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

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

/// The fuel gauge shares the PMIC bus, `hsi2c@14360000`, whose device tree node sets neither
/// `samsung,reset-before-trans` nor `samsung,stop-after-trans`.
const FUEL_GAUGE_BUS: BusPolicy = BusPolicy {
    reset_before_message: false,
    stop_after_message: false,
};

fn bus<'a>(
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
) -> Master<Region<'a>, fn() -> u64> {
    Master::new(Region { kernel, window }, clock, FUEL_GAUGE_BUS)
}

fn word<R: Registers, C: FnMut() -> u64>(
    master: &mut Master<R, C>,
    address: u8,
    register: u8,
) -> Result<u16, BusError> {
    let mut bytes = [0u8; 2];
    master.send(address, &[register], false)?;
    master.receive(address, &mut bytes, true)?;
    Ok(u16::from_le_bytes(bytes))
}

fn byte<R: Registers, C: FnMut() -> u64>(
    master: &mut Master<R, C>,
    address: u8,
    register: u8,
) -> Result<u8, BusError> {
    let mut bytes = [0u8; 1];
    master.send(address, &[register], false)?;
    master.receive(address, &mut bytes, true)?;
    Ok(bytes[0])
}

fn sample(kernel: &mut Kernel, window: &CapabilityHandle) -> Result<Sample, BusError> {
    let mut master = bus(kernel, window);
    Ok(Sample {
        status: word(&mut master, GAUGE_ADDRESS, GAUGE_STATUS)?,
        repsoc: word(&mut master, GAUGE_ADDRESS, GAUGE_REPSOC)?,
        vcell: word(&mut master, GAUGE_ADDRESS, GAUGE_VCELL)?,
        current: word(&mut master, GAUGE_ADDRESS, GAUGE_CURRENT)?,
        chgin_ok: byte(&mut master, CHARGER_ADDRESS, CHARGER_INT_OK)?,
        chg_details: byte(&mut master, CHARGER_ADDRESS, CHARGER_DETAILS_01)?,
    })
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8], status: i32) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, status)
}

fn report_bus(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    label: &[u8],
) {
    let (ctl, usi) = {
        let mut region = Region {
            kernel: &mut *kernel,
            window,
        };
        (region.get(CTL), region.get(USI_CON))
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"max77705d: "),
            Part::Text(label),
            Part::Text(b" CTL "),
            Part::Number(ctl.unwrap_or(u32::MAX)),
            Part::Text(b" USI_CON "),
            Part::Number(usi.unwrap_or(u32::MAX)),
            Part::Text(b"\n"),
        ],
    );
}

fn select_i2c_mode(kernel: &mut Kernel, console: CapabilityHandle, usi: &CapabilityHandle) {
    let (written, before, after) = {
        let mut conf = Region {
            kernel: &mut *kernel,
            window: usi,
        };
        let before = conf.get(0);
        let written = conf.put(0, USI_MODE_I2C);
        (written, before, conf.get(0))
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"max77705d: usi conf before "),
            Part::Number(before.unwrap_or(u32::MAX)),
            Part::Text(if written {
                b" written, reads "
            } else {
                b" write refused, reads "
            }),
            Part::Number(after.unwrap_or(u32::MAX)),
            Part::Text(b"\n"),
        ],
    );
}

fn bus_error_name(error: BusError) -> &'static [u8] {
    match error {
        BusError::Length => b"length",
        BusError::Register => b"register",
        BusError::Clock => b"clock",
        BusError::AddressNoAck => b"address NACK",
        BusError::DataNoAck => b"data NACK",
        BusError::Aborted => b"aborted",
        BusError::Timeout => b"timeout",
    }
}

/// Logs why a fuel gauge read failed, then the controller's transfer and FIFO status. INT_STATUS
/// is cleared by the event check that reports the failure, so its word is printed as the
/// controller left it.
fn report_failure(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    error: BusError,
) {
    let (int_status, trans_status, fifo_status) = {
        let mut region = Region {
            kernel: &mut *kernel,
            window,
        };
        (
            region.get(INT_STATUS),
            region.get(TRANS_STATUS),
            region.get(FIFO_STATUS),
        )
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"max77705d: the fuel gauge read failed: "),
            Part::Text(bus_error_name(error)),
            Part::Text(b"\n"),
            Part::Text(b"max77705d: hsi2c INT_STATUS "),
            Part::Number(int_status.unwrap_or(u32::MAX)),
            Part::Text(b" TRANS_STATUS "),
            Part::Number(trans_status.unwrap_or(u32::MAX)),
            Part::Text(b" FIFO_STATUS "),
            Part::Number(fifo_status.unwrap_or(u32::MAX)),
            Part::Text(b"\n"),
        ],
    );
}

/// Control registers of the two bus pins, gpm14 and gpm15, in the pin controller block. Each bank
/// has one pin and a 0x20 stride, so gpm14 is bank 12 and gpm15 is bank 13. These are the only
/// offsets the driver writes.
const NAMED_CONTROL: [u32; 2] = [0x180, 0x1a0];
const BANK_STRIDE_CHECK: [u32; 3] = [0x04, 0x08, 0x0c];
const I2C_FUNCTION_BUS: u32 = 0x2;

/// Sets the function of each bus pin to I2C and logs both pins on one line. A named control
/// register is written only when its bank words have the layout the dump showed, and the write is
/// read back before it counts.
fn mux_bus_pins(kernel: &mut Kernel, console: CapabilityHandle, pins: &CapabilityHandle) {
    let mut parts: [Part; 1 + NAMED_CONTROL.len() * 6 + 1] = array::from_fn(|_| Part::Text(b""));
    parts[0] = Part::Text(b"max77705d: bus pins");
    for (index, offset) in NAMED_CONTROL.into_iter().enumerate() {
        let (before, layout, after) = {
            let mut region = Region {
                kernel: &mut *kernel,
                window: pins,
            };
            let before = region.get(offset);
            let layout = before.is_some_and(|value| value <= 1)
                && BANK_STRIDE_CHECK.iter().all(|extra| {
                    let word = region.get(offset + extra);
                    if *extra == 0x0c {
                        word == Some(2)
                    } else {
                        word.is_some_and(|word| word <= 1)
                    }
                });
            let after = match (before, layout) {
                (Some(value), true) => {
                    let muxed = (value & !0xF) | I2C_FUNCTION_BUS;
                    if region.put(offset, muxed) {
                        region.get(offset)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            (before, layout, after)
        };
        let verified = after.is_some_and(|value| value & 0xF == I2C_FUNCTION_BUS);
        let status: &[u8] = if !layout {
            b" refused, bank layout unexpected"
        } else if verified {
            b" set to i2c, reads "
        } else {
            b" write not verified, reads "
        };
        let base = 1 + index * 6;
        parts[base] = Part::Text(b" +");
        parts[base + 1] = Part::Hex4(offset as u16);
        parts[base + 2] = Part::Text(b" before ");
        parts[base + 3] = Part::Number(before.unwrap_or(u32::MAX));
        parts[base + 4] = Part::Text(status);
        parts[base + 5] = Part::Number(after.unwrap_or(u32::MAX));
    }
    let last = parts.len() - 1;
    parts[last] = Part::Text(b"\n");
    write(kernel, console, &parts);
}

/// Logs the first reading the driver takes, so the battery state can be compared with the stock
/// kernel's reading.
fn report_first_sample(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    sample: Sample,
    report: &PowerReport,
) {
    let milliamps = decode::current_ma(sample.current, FG_RSENSE_MICRO_OHM);
    let state: &[u8] = match report.charge {
        CHARGE_CHARGING => b"charging",
        CHARGE_DISCHARGING => b"discharging",
        CHARGE_FULL => b"full",
        _ => b"unknown",
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"max77705d: soc "),
            Part::Number(u32::from(report.battery_percent)),
            Part::Text(b"% vcell "),
            Part::Number(decode::vcell_mv(sample.vcell)),
            Part::Text(b" mV current "),
            Part::Text(if milliamps < 0 { b"-" } else { b"" }),
            Part::Number(milliamps.unsigned_abs()),
            Part::Text(b" charger "),
            Part::Text(state),
            Part::Text(b"\n"),
        ],
    );
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let usi = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let pins = require(&mut kernel, CAPABILITY_DT_REGION_3);
    let power = require(&mut kernel, CAPABILITY_POWER_SOURCE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);

    mux_bus_pins(&mut kernel, console, &pins);
    select_i2c_mode(&mut kernel, console, &usi);
    report_bus(&mut kernel, console, &window, b"before start");
    let started = bus(&mut kernel, &window).start();
    report_bus(&mut kernel, console, &window, b"after start");
    if started.is_err() {
        fail(
            &mut kernel,
            console,
            b"max77705d: the bus did not start\n",
            EXIT_BUS_NOT_STARTED,
        );
    }

    let mut readings_failed = false;
    let mut announced = false;
    let mut first_sample_logged = false;
    loop {
        let report = match sample(&mut kernel, &window) {
            Ok(sample) => {
                readings_failed = false;
                let report = decode::report(sample);
                if !first_sample_logged {
                    report_first_sample(&mut kernel, console, sample, &report);
                    first_sample_logged = true;
                }
                report
            }
            Err(error) => {
                if !readings_failed {
                    report_failure(&mut kernel, console, &window, error);
                }
                readings_failed = true;
                PowerReport::default()
            }
        };
        if kernel.power_report(&power, &report).status != 0 {
            fail(
                &mut kernel,
                console,
                b"max77705d: the power report was refused\n",
                EXIT_REPORT_REFUSED,
            );
        }
        if !announced {
            if !send_service(&mut kernel, &control, &ServiceMessage::ready()) {
                fail(
                    &mut kernel,
                    console,
                    b"max77705d: nothing was listening for readiness\n",
                    EXIT_NOT_LISTENING,
                );
            }
            announced = true;
        }
        let _ = kernel.wait_ms(POLL_MS);
    }
}
