#![no_main]
#![no_std]

use artery_panic as _;

use acpm::channel::{
    DOORBELL_OFFSET, Error as AcpmError, MAILBOX_REGISTERS, Plugins, RING_SNAPSHOT_SLOTS, Ring,
    RxSnapshot,
};
use acpm::regulator::RailState;
use acpm::request::{response_status, response_value};
use artery_abi::capability::CAPABILITY_INPUT_DRIVER;
use artery_abi::capability::{
    CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2,
    CAPABILITY_DT_REGION_3, CAPABILITY_DT_REGION_4, CAPABILITY_DT_REGION_5, CAPABILITY_DT_REGION_6,
    CAPABILITY_DT_REGION_7, CAPABILITY_DT_REGION_8,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::SourceRecord;
use artery_abi::kernel_state::KERNEL_STATE_INPUT_DRIVER_REASON_CAP;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent,
    WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, granted, kernel, require, time};
use controlport::channel::send_service;
use eint::bank::{
    self, GPA0, GPA1, Level, PULL_NONE, Registers as PinRegisters, TRIGGER_LOW_LEVEL, set_pull,
    with_pin_field,
};
use hsi2c::master::{BusPolicy, Error as BusError, Master, Registers};
use hsi2c::register as bus_reg;
use sec_tsd::event::{self, Action, EVENT_BYTES, Touch};

mod rails;

const CHIP_ADDRESS: u8 = 0x48;
/// The touch bus node carries `samsung,reset-before-trans` and `samsung,stop-after-trans`.
const TOUCH_BUS: BusPolicy = BusPolicy {
    reset_before_message: true,
    stop_after_message: true,
};
const CHIP_ID: [u8; 4] = *b"SE7a";
const OPCODE_SENSE_ON: u8 = 0x10;
const OPCODE_SET_TOUCHFUNCTION: u8 = 0x30;
const OPCODE_CLEAR_EVENT_STACK: u8 = 0x62;
/// Touch functions the stock probe turns on: touch, palm and wet (`SEC_TS_DEFAULT_ENABLE_BIT_SETFUNC`).
const TOUCH_DEFAULT_ENABLE: u16 = 0x61;
const OPCODE_DEVICE_ID: u8 = 0x22;
const OPCODE_READ_ONE_EVENT: u8 = 0x60;
const OPCODE_IMAGE_VERSION: u8 = 0xA3;
const EVENT_TYPE_STATUS: u8 = 2;
const EVENT_ACK_BOOT_COMPLETE: u8 = 0x00;
const BOOT_TRIES: u32 = 100;
const BOOT_TRY_MS: u64 = 20;
/// The stock tree's regulator-ramp-delay of both touch rails, 12 ms: the controller is not read
/// before its supply has ramped. Stock `sec_ts_probe` waits 70 ms after enabling the rails
/// (`sec_ts_delay(70)`, sec_ts.c ~2259) when they are not boot-on, which they are not here.
const RAIL_RAMP_MS: u64 = 70;
/// Wait between the two rail enables: stock `sec_ts_power` waits 1 ms after `tsp_io` (LDO35)
/// is enabled and before `tsp_avdd` (LDO43) (sec_ts.c ~1690).
const RAIL_STEP_MS: u64 = 1;
/// Wait before the ungated device-id read: the first retry interval of the vendor probe.
const PROBE_SETTLE_MS: u64 = 20;
/// Polls the touch line may stay high before the boot wait gives up. The chip booted under the
/// bootloader and its boot event is gone, so the device id is read without it.
const LINE_HIGH_POLLS: u32 = 10;
/// Exit statuses of a refused start. The kernel keeps the status as the driver's exit, so the
/// status strip shows which step refused: 10 bus not started, 11 address refused, 12 data
/// refused, 13 bus timeout or abort, 15 chip id not SE7a.
const EXIT_BUS_NOT_STARTED: i32 = 10;
const EXIT_ADDRESS_REFUSED: i32 = 11;
const EXIT_DATA_REFUSED: i32 = 12;
const EXIT_BUS_TIMEOUT: i32 = 13;
const EXIT_CHIP_ID: i32 = 15;
const DEVICE_ID_BYTES: usize = 5;
const IMAGE_VERSION_BYTES: usize = 4;
const EVENTS_PER_INTERRUPT: usize = 16;
const CONTACTS: usize = 16;
/// Move events logged before the per-contact rate limit applies, so a touch shows in the log.
const FIRST_MOVES_LOGGED: u32 = 5;
const UNDECODED_LOGGED: u32 = 2;
/// Interval of the IRQ and touch-line report, and the delay after sensing before the one-time
/// FIFO poll.
const REPORT_INTERVAL_NS: u64 = 2_000_000_000;
const FIFO_POLL_AFTER_NS: u64 = 10_000_000_000;
const NANOS_PER_MILLI: u64 = 1_000_000;
const MOVE_LOG_INTERVAL_NS: u64 = 100_000_000;
const TOUCH_PIN: u8 = 0;
const FIRST_INTERRUPT_WAIT_MS: i64 = 1000;
const POLL_INTERVAL_MS: i64 = 16;
/// Event reads that may fail in a row before the driver gives up. Each read starts from a
/// controller reset, so a single refused transfer costs one event, not the driver.
const FAILED_READS_LIMIT: u32 = 8;

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8]) -> ! {
    fail_with(kernel, console, message, 1)
}

fn fail_with(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8], status: i32) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    let body = message.strip_prefix(b"sec_ts: ").unwrap_or(message);
    let body = body.strip_suffix(b"\n").unwrap_or(body);
    let _ = kernel.input_driver_reason(body);
    exit(kernel, status)
}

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

/// Four-byte register window of one device tree node, read and written through the kernel.
struct Window<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl PinRegisters for Window<'_> {
    fn get(&mut self, offset: u64) -> Option<u32> {
        let reply = self.kernel.region_read(self.window, offset, 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn put(&mut self, offset: u64, value: u32) -> bool {
        self.kernel
            .region_write(self.window, offset, 4, u64::from(value))
            .status
            == 0
    }
}

/// Value the vendor USI driver writes to a USI v2 mode register for "i2c".
const USI_MODE_I2C: u32 = 1 << 2;
/// Pin control register of the GPP1 bank, and the pins of the touch bus on it. Each pin has a
/// four-bit function field, set to the function number the hsi2c10-bus pinctrl node names.
const GPP1_CON: u64 = 0x20;
const BUS_PINS: [u8; 2] = [4, 5];
const BUS_FUNCTION_I2C: u32 = 0x2;

/// Switches the USI block to I2C and routes the bus pins to their I2C function. Each step writes
/// its register and reads it back, so the log says what the controller was left with.
fn select_bus(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    usi: &CapabilityHandle,
    pinctrl: &CapabilityHandle,
) -> bool {
    let (written, read) = {
        let mut window = Window {
            kernel: &mut *kernel,
            window: usi,
        };
        let written = window.put(0, USI_MODE_I2C);
        (written, window.get(0))
    };
    report_register(kernel, console, b"usi mode", written, read);
    let (written, read) = {
        let mut window = Window {
            kernel: &mut *kernel,
            window: pinctrl,
        };
        let before = window.get(GPP1_CON);
        let muxed = before.map(|value| {
            BUS_PINS.iter().fold(value, |acc, pin| {
                with_pin_field(acc, *pin, BUS_FUNCTION_I2C)
            })
        });
        let written = muxed.is_some_and(|value| window.put(GPP1_CON, value));
        (written, window.get(GPP1_CON))
    };
    report_register(kernel, console, b"bus pins", written, read);
    read.is_some() && written
}

fn report_register(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    label: &[u8],
    written: bool,
    read: Option<u32>,
) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: "),
            Part::Text(label),
            Part::Text(if written {
                b" written, reads "
            } else {
                b" write refused, reads "
            }),
            Part::Number(read.unwrap_or(u32::MAX)),
            Part::Text(b"\n"),
        ],
    );
}

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

fn bus<'a>(
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
) -> Master<Region<'a>, fn() -> u64> {
    Master::new(Region { kernel, window }, clock, TOUCH_BUS)
}

fn read_chip(
    kernel: &mut Kernel,
    window: &CapabilityHandle,
    opcode: u8,
    out: &mut [u8],
) -> Result<u32, BusError> {
    let mut master = bus(kernel, window);
    master.send(CHIP_ADDRESS, &[opcode], false)?;
    master.receive(CHIP_ADDRESS, out, true)
}

/// The short name of a bus error for the status strip, which has a line of about 64 bytes.
fn short_kind(error: BusError) -> &'static [u8] {
    match error {
        BusError::Clock => b"clock gated",
        BusError::AddressNoAck => b"address not acked",
        BusError::DataNoAck => b"data not acked",
        BusError::Timeout | BusError::Aborted => b"timed out",
        BusError::Length | BusError::Register => b"register refused",
    }
}

/// Logs what the controller reports for a failed step, then exits with the status for its kind.
fn bus_refused(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    step: &[u8],
    error: BusError,
) -> ! {
    let (kind, status): (&[u8], i32) = match error {
        BusError::Clock => (b"controller clock gated", EXIT_BUS_NOT_STARTED),
        BusError::AddressNoAck => (b"address not acknowledged", EXIT_ADDRESS_REFUSED),
        BusError::DataNoAck => (b"data byte not acknowledged", EXIT_DATA_REFUSED),
        BusError::Timeout | BusError::Aborted => {
            (b"transfer timed out or aborted", EXIT_BUS_TIMEOUT)
        }
        BusError::Length | BusError::Register => (b"register access refused", EXIT_BUS_TIMEOUT),
    };
    let trans = kernel
        .region_read(window, u64::from(bus_reg::TRANS_STATUS), 4)
        .result as u32;
    let int = kernel
        .region_read(window, u64::from(bus_reg::INT_STATUS), 4)
        .result as u32;
    let mut reason = [0u8; KERNEL_STATE_INPUT_DRIVER_REASON_CAP];
    let mut reason_len = 0usize;
    let int_digits = hex_digits(int);
    let parts: [&[u8]; 5] = [
        step,
        b": ",
        short_kind(error),
        b", int status 0x",
        &int_digits[4..],
    ];
    for part in parts {
        let take = part.len().min(reason.len() - reason_len);
        reason[reason_len..reason_len + take].copy_from_slice(&part[..take]);
        reason_len += take;
    }
    let _ = kernel.input_driver_reason(&reason[..reason_len]);
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: "),
            Part::Text(step),
            Part::Text(b" failed: "),
            Part::Text(kind),
            Part::Text(b", trans status "),
            Part::Hex4(trans as u16),
            Part::Text(b" int status "),
            Part::Hex4(int as u16),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, status)
}

fn hex_digits(value: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    for (index, slot) in out.iter_mut().enumerate() {
        let nibble = (value >> (28 - 4 * index)) & 0xF;
        *slot = b"0123456789ABCDEF"[nibble as usize];
    }
    out
}

/// Logs a byte string as hex pairs after a label, then ends the line, without allocating.
fn log_bytes(kernel: &mut Kernel, console: CapabilityHandle, label: &[u8], bytes: &[u8]) {
    let mut parts = [const { Part::Text(b"") }; 18];
    parts[0] = Part::Text(label);
    let count = bytes.len().min(8);
    for (index, byte) in bytes[..count].iter().enumerate() {
        parts[1 + 2 * index] = Part::Text(b" ");
        parts[2 + 2 * index] = Part::Hex4(u16::from(*byte));
    }
    parts[1 + 2 * count] = Part::Text(b"\n");
    write(kernel, console, &parts[..2 + 2 * count]);
}

/// Controller registers read after the first event read, with their names for the log.
const DIAG_REGISTERS: [(&[u8], u32); 14] = [
    (b"CTL", bus_reg::CTL),
    (b"FIFO_CTL", bus_reg::FIFO_CTL),
    (b"TRAILIG_CTL", bus_reg::TRAILIG_CTL),
    (b"INT_STATUS", bus_reg::INT_STATUS),
    (b"FIFO_STATUS", bus_reg::FIFO_STATUS),
    (b"CONF", bus_reg::CONF),
    (b"AUTO_CONF", bus_reg::AUTO_CONF),
    (b"TRANS_STATUS", bus_reg::TRANS_STATUS),
    (b"TIMING_FS1", bus_reg::TIMING_FS1),
    (b"TIMING_FS2", bus_reg::TIMING_FS2),
    (b"TIMING_FS3", bus_reg::TIMING_FS3),
    (b"ADDR", bus_reg::ADDR),
    (b"INT_ENABLE", bus_reg::INT_ENABLE),
    (b"USI_CON", bus_reg::USI_CON),
];

/// Logs the first event read in full: its outcome, the most bytes the RX FIFO held, the touch
/// line level, the controller registers and the event bytes. An empty FIFO and a FIFO that held
/// real bytes differ in the peak, so zeros in the event can be told apart.
fn log_first_read(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    pins: &CapabilityHandle,
    result: &Result<u32, BusError>,
    event: &[u8; EVENT_BYTES],
) {
    let (outcome, peak): (&[u8], u32) = match result {
        Ok(peak) => (b"ok", *peak),
        Err(_) => (b"refused", 0),
    };
    let line = bank::level(
        &mut Window {
            kernel: &mut *kernel,
            window: pins,
        },
        GPA1,
        TOUCH_PIN,
    );
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: first event read "),
            Part::Text(outcome),
            Part::Text(b", fifo peak "),
            Part::Number(peak),
            Part::Text(b", touch line "),
            Part::Text(match line {
                Some(Level::High) => b"high",
                Some(Level::Low) => b"low",
                None => b"unknown",
            }),
            Part::Text(b"\n"),
        ],
    );
    log_registers(kernel, console, window);
    log_bytes(kernel, console, b"sec_ts: first event bytes", event);
}

/// Logs the controller registers the transfer depends on, by name.
fn log_registers(kernel: &mut Kernel, console: CapabilityHandle, window: &CapabilityHandle) {
    for (name, offset) in DIAG_REGISTERS {
        let value = kernel.region_read(window, u64::from(offset), 4).result as u32;
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: "),
                Part::Text(name),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(value)),
                Part::Text(b"\n"),
            ],
        );
    }
}

/// Reads the touch line once for a log line: `Some(true)` is high, `Some(false)` low.
fn touch_line(kernel: &mut Kernel, pins: &CapabilityHandle) -> Option<Level> {
    bank::level(
        &mut Window {
            kernel: &mut *kernel,
            window: pins,
        },
        GPA1,
        TOUCH_PIN,
    )
}

/// Polls the chip's event queue until it reports boot complete. As the vendor probe does, an
/// event is read only while the touch line is low, which is the chip's signal that it has one.
/// Every poll is logged with the line level, so a flash shows whether the chip was asserting it.
/// Returns the last event read when the chip never reports boot complete.
fn await_boot(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    pins: &CapabilityHandle,
    window: &CapabilityHandle,
) -> Result<(), [u8; EVENT_BYTES]> {
    let mut last = [0u8; EVENT_BYTES];
    let mut reads = 0u32;
    let mut high_polls = 0u32;
    for attempt in 0..BOOT_TRIES {
        let line = touch_line(kernel, pins);
        if line == Some(Level::Low) {
            high_polls = 0;
            let result = read_chip(kernel, window, OPCODE_READ_ONE_EVENT, &mut last);
            if reads == 0 {
                log_first_read(kernel, console, window, pins, &result, &last);
            } else {
                write(
                    kernel,
                    console,
                    &[
                        Part::Text(b"sec_ts: boot read "),
                        Part::Number(attempt),
                        Part::Text(b" touch line low, "),
                        Part::Text(if result.is_ok() { b"ok" } else { b"refused" }),
                        Part::Text(b"\n"),
                    ],
                );
            }
            reads += 1;
            if result.is_ok()
                && (last[0] >> 2) & 0xF == EVENT_TYPE_STATUS
                && last[1] == EVENT_ACK_BOOT_COMPLETE
            {
                return Ok(());
            }
        } else {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: boot poll "),
                    Part::Number(attempt),
                    Part::Text(b" touch line high, no read\n"),
                ],
            );
            high_polls += 1;
            if high_polls == LINE_HIGH_POLLS {
                write(
                    kernel,
                    console,
                    &[Part::Text(
                        b"sec_ts: touch line stayed high, reading the device id without a boot event\n",
                    )],
                );
                return Err(last);
            }
        }
        let _ = kernel.wait_ms(BOOT_TRY_MS);
    }
    Err(last)
}

/// A clock register of the USI03 path. A `gate` register is a GOUT block whose MANUAL and CG_VAL
/// bits say whether the block is forced on and whether its clock is running. A QCH register has
/// no such bits, so it is logged raw.
struct ClockRegister {
    name: &'static [u8],
    offset: u32,
    gate: bool,
}

/// Registers of the PERIC0 block, relative to its base, that feed the USI03 I2C block.
const PERIC0_CLOCKS: [ClockRegister; 14] = [
    ClockRegister {
        name: b"PERIC0 PLL_CON0 MUX_IP_USER",
        offset: 0x0120,
        gate: false,
    },
    ClockRegister {
        name: b"PERIC0 PLL_CON2 MUX_IP_USER",
        offset: 0x0128,
        gate: false,
    },
    ClockRegister {
        name: b"PERIC0 DIV USI03_USI",
        offset: 0x1810,
        gate: false,
    },
    ClockRegister {
        name: b"PERIC0 DIV USI_I2C",
        offset: 0x1828,
        gate: false,
    },
    ClockRegister {
        name: b"PERIC0 GATE CLK USI03_USI",
        offset: 0x2018,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 GATE CLK USI_I2C",
        offset: 0x2030,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 RSTNSYNC USI03_I2C",
        offset: 0x2068,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 RSTNSYNC USI03_USI",
        offset: 0x206C,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 GOUT USI03_I2C IPCLK",
        offset: 0x20D4,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 GOUT USI03_I2C PCLK",
        offset: 0x20D8,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 GOUT USI03_USI IPCLK",
        offset: 0x20DC,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 GOUT USI03_USI PCLK",
        offset: 0x20E0,
        gate: true,
    },
    ClockRegister {
        name: b"PERIC0 QCH USI03_I2C",
        offset: 0x3034,
        gate: false,
    },
    ClockRegister {
        name: b"PERIC0 QCH USI03_USI",
        offset: 0x3038,
        gate: false,
    },
];

/// Registers of the CMU block that drive the PERIC0 clock muxes, relative to its base.
const CMU_CLOCKS: [ClockRegister; 6] = [
    ClockRegister {
        name: b"CMU MUX CLKCMU_PERIC0_IP",
        offset: 0x10B0,
        gate: false,
    },
    ClockRegister {
        name: b"CMU DIV CLKCMU_PERIC0_IP",
        offset: 0x18B4,
        gate: false,
    },
    ClockRegister {
        name: b"CMU GATE CLKCMU_PERIC0_IP",
        offset: 0x20BC,
        gate: true,
    },
    ClockRegister {
        name: b"CMU MUX CLKCMU_PERIC0_BUS",
        offset: 0x10AC,
        gate: false,
    },
    ClockRegister {
        name: b"CMU DIV CLKCMU_PERIC0_BUS",
        offset: 0x18B0,
        gate: false,
    },
    ClockRegister {
        name: b"CMU GATE CLKCMU_PERIC0_BUS",
        offset: 0x20B8,
        gate: true,
    },
];

/// Logs every clock register of the USI03 path once, read through the two board windows. The
/// windows are read-only, so this is the only access to the clock tree.
fn log_clock_tree(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    peric0: &CapabilityHandle,
    cmu: &CapabilityHandle,
) {
    log_clock_table(kernel, console, peric0, &PERIC0_CLOCKS);
    log_clock_table(kernel, console, cmu, &CMU_CLOCKS);
}

fn log_clock_table(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    table: &[ClockRegister],
) {
    for register in table {
        let reply = kernel.region_read(window, u64::from(register.offset), 4);
        if reply.status != 0 {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: clock "),
                    Part::Text(register.name),
                    Part::Text(b" unreadable\n"),
                ],
            );
            continue;
        }
        let value = reply.result as u32;
        let digits = hex_digits(value);
        let mut parts = [const { Part::Text(b"") }; 9];
        parts[0] = Part::Text(b"sec_ts: clock ");
        parts[1] = Part::Text(register.name);
        parts[2] = Part::Text(b" 0x");
        parts[3] = Part::Text(&digits);
        let count = if register.gate {
            parts[4] = Part::Text(b" manual ");
            parts[5] = Part::Number((value >> 20) & 1);
            parts[6] = Part::Text(b" cg_val ");
            parts[7] = Part::Number((value >> 21) & 1);
            parts[8] = Part::Text(b"\n");
            9
        } else {
            parts[4] = Part::Text(b"\n");
            5
        };
        write(kernel, console, &parts[..count]);
    }
}

/// Eight hex digits of a register read, or the word REFUSED when the read was refused.
fn hex_text(value: Option<u32>) -> [u8; 8] {
    value.map_or(*b"REFUSED ", hex_digits)
}

/// Logs the touch pin's pull, then sets it to none, the pull the vendor node gives the attention
/// line. The new value is read back, so the log shows what the pad was left with.
fn log_eint_banks(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    pins: &CapabilityHandle,
    stage: &[u8],
) {
    let mut window = Window {
        kernel: &mut *kernel,
        window: pins,
    };
    let banks = [("gpa0", GPA0), ("gpa1", GPA1)];
    let values = banks.map(|(name, bank)| {
        (
            name,
            window.get(bank.wakeup_con()),
            window.get(bank.wakeup_mask()),
            window.get(bank.wakeup_pend()),
        )
    });
    for (name, con, mask, pend) in values {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: "),
                Part::Text(stage),
                Part::Text(b" "),
                Part::Text(name.as_bytes()),
                Part::Text(b" wakeup con 0x"),
                Part::Text(&hex_text(con)),
                Part::Text(b" mask 0x"),
                Part::Text(&hex_text(mask)),
                Part::Text(b" pend 0x"),
                Part::Text(&hex_text(pend)),
                Part::Text(b"\n"),
            ],
        );
    }
}

fn log_touch_pull(kernel: &mut Kernel, console: CapabilityHandle, pins: &CapabilityHandle) {
    let mut window = Window {
        kernel: &mut *kernel,
        window: pins,
    };
    let con = window.get(GPA1.con());
    let dat = window.get(GPA1.dat());
    let pud = window.get(GPA1.pud());
    let written = set_pull(&mut window, GPA1, TOUCH_PIN, PULL_NONE);
    let after = window.get(GPA1.pud());
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: gpa1 pin 0 before con 0x"),
            Part::Text(&hex_text(con)),
            Part::Text(b" dat 0x"),
            Part::Text(&hex_text(dat)),
            Part::Text(b" pud 0x"),
            Part::Text(&hex_text(pud)),
            Part::Text(b"\n"),
        ],
    );
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: gpa1 pin 0 pull none "),
            Part::Text(if written {
                &b"written"[..]
            } else {
                &b"refused"[..]
            }),
            Part::Text(b" after pud 0x"),
            Part::Text(&hex_text(after)),
            Part::Text(b"\n"),
        ],
    );
}

fn log_rail(kernel: &mut Kernel, console: CapabilityHandle, name: &[u8], rail: RailState) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: rail "),
            Part::Text(name),
            Part::Text(if rail.enabled {
                &b" on "[..]
            } else {
                &b" off "[..]
            }),
            Part::Number(rail.microvolts),
            Part::Text(b" uV selector "),
            Part::Number(u32::from(rail.selector)),
            Part::Text(b"\n"),
        ],
    );
}

/// The reason an ACPM read was not answered, for the log.
fn acpm_reason(error: AcpmError) -> &'static [u8] {
    match error {
        AcpmError::Memory => b"window refused",
        AcpmError::NoChannel => b"channel 2 not in the firmware table",
        AcpmError::BadTable { .. } => b"channel table malformed",
        AcpmError::QueueFull => b"request queue full",
        AcpmError::Timeout => b"no reply from the firmware",
        AcpmError::Refused(_) => b"firmware refused the request",
        AcpmError::OutOfRange => b"voltage is not a regulator step",
    }
}

/// Runs one step on the rail channel and returns its result. The channel borrows the kernel for
/// the step only, so the caller can log between steps.
fn with_rails<R>(
    kernel: &mut Kernel,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
    step: impl FnOnce(&mut rails::Touch<'_>) -> R,
) -> Result<R, AcpmError> {
    let windows = rails::Windows {
        kernel,
        mailbox,
        sram,
    };
    let mut channel = rails::open(windows)?;
    Ok(step(&mut channel))
}

fn rails_refused(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], error: AcpmError) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: rails "),
            Part::Text(step),
            Part::Text(b", "),
            Part::Text(acpm_reason(error)),
            Part::Text(b"\n"),
        ],
    );
    if let AcpmError::BadTable {
        check,
        value,
        limit,
    } = error
    {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: table check "),
                Part::Text(check.as_bytes()),
                Part::Text(b" value 0x"),
                Part::Text(&hex_digits(value)),
                Part::Text(b" limit 0x"),
                Part::Text(&hex_digits(limit)),
                Part::Text(b"\n"),
            ],
        );
    }
    if let AcpmError::Refused(status) = error {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: firmware status "),
                Part::Number(u32::from(status)),
                Part::Text(b"\n"),
            ],
        );
    }
}

/// Logs the two reply words the firmware wrote for one request. A request with no reply taken
/// from the queue is logged as `reply none`, never as zero words.
fn log_reply(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    rail: &[u8],
    op: &[u8],
    reply: Option<[u32; 2]>,
    rx: Result<RxSnapshot, AcpmError>,
) {
    match reply {
        None => write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: rail "),
                Part::Text(rail),
                Part::Text(b" "),
                Part::Text(op),
                Part::Text(b" reply none\n"),
            ],
        ),
        Some([sequence, value]) => write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: rail "),
                Part::Text(rail),
                Part::Text(b" "),
                Part::Text(op),
                Part::Text(b" reply 0x"),
                Part::Text(&hex_digits(sequence)),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(value)),
                Part::Text(b" dest 0x"),
                Part::Text(&hex_digits(u32::from(response_value(value)))),
                Part::Text(b" return 0x"),
                Part::Text(&hex_digits(u32::from(response_status(value)))),
                Part::Text(b"\n"),
            ],
        ),
    };
    log_rx_ring(kernel, console, rail, op, rx);
}

/// Logs the receive ring as it stands: both pointers, then each slot's first four words.
fn log_rx_ring(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    rail: &[u8],
    op: &[u8],
    rx: Result<RxSnapshot, AcpmError>,
) {
    let snapshot = match rx {
        Ok(snapshot) => snapshot,
        Err(error) => return rails_refused(kernel, console, b"rx ring not read", error),
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: rx ring "),
            Part::Text(rail),
            Part::Text(b" "),
            Part::Text(op),
            Part::Text(b" front 0x"),
            Part::Text(&hex_digits(snapshot.front)),
            Part::Text(b" rear 0x"),
            Part::Text(&hex_digits(snapshot.rear)),
            Part::Text(b" len 0x"),
            Part::Text(&hex_digits(snapshot.len)),
            Part::Text(b"\n"),
        ],
    );
    for (index, words) in snapshot
        .elements
        .iter()
        .enumerate()
        .take(snapshot.len.min(RING_SNAPSHOT_SLOTS as u32) as usize)
    {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: rx ring "),
                Part::Text(rail),
                Part::Text(b" "),
                Part::Text(op),
                Part::Text(b" slot "),
                Part::Number(index as u32),
                Part::Text(b" words 0x"),
                Part::Text(&hex_digits(words[0])),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(words[1])),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(words[2])),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(words[3])),
                Part::Text(b"\n"),
            ],
        );
    }
}

/// Channel 2 as the first request left it, read in the same window as the request: the transmit
/// ring and its first element, the mailbox right after the doorbell and now, and the interrupt
/// status.
struct AfterRequest {
    tx: Result<Ring, AcpmError>,
    element: Result<[u32; 4], AcpmError>,
    mailbox: Result<[u32; 6], AcpmError>,
    doorbell_mailbox: [u32; 6],
    status: Result<u32, AcpmError>,
}

fn log_after_request(kernel: &mut Kernel, console: CapabilityHandle, after: AfterRequest) {
    log_ring(kernel, console, b"tx after request", after.tx);
    match after.element {
        Ok(words) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: channel 2 tx element 0 words 0x"),
                    Part::Text(&hex_digits(words[0])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(words[1])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(words[2])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(words[3])),
                    Part::Text(b"\n"),
                ],
            );
        }
        Err(error) => rails_refused(kernel, console, b"element not read", error),
    }
    match after.status {
        Ok(status) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: channel 2 interrupt status 0x"),
                    Part::Text(&hex_digits(status)),
                    Part::Text(b" after the first request\n"),
                ],
            );
        }
        Err(error) => rails_refused(kernel, console, b"status not read", error),
    }
    match after.mailbox {
        Ok(now) => {
            for (index, (name, _)) in MAILBOX_REGISTERS.iter().enumerate() {
                write(
                    kernel,
                    console,
                    &[
                        Part::Text(b"sec_ts: mailbox "),
                        Part::Text(name.as_bytes()),
                        Part::Text(b" at doorbell 0x"),
                        Part::Text(&hex_digits(after.doorbell_mailbox[index])),
                        Part::Text(b" after timeout 0x"),
                        Part::Text(&hex_digits(now[index])),
                        Part::Text(b"\n"),
                    ],
                );
            }
        }
        Err(error) => rails_refused(kernel, console, b"mailbox not read", error),
    }
}

/// Logs one ring of channel 2 as the firmware left it: base, front and rear pointers, and the
/// queue length and element size.
fn log_ring(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    name: &[u8],
    ring: Result<Ring, AcpmError>,
) {
    let ring = match ring {
        Ok(ring) => ring,
        Err(error) => return rails_refused(kernel, console, b"ring not read", error),
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: channel 2 "),
            Part::Text(name),
            Part::Text(b" base 0x"),
            Part::Text(&hex_digits(ring.base)),
            Part::Text(b" front 0x"),
            Part::Text(&hex_digits(ring.front)),
            Part::Text(b" rear 0x"),
            Part::Text(&hex_digits(ring.rear)),
            Part::Text(b" len 0x"),
            Part::Text(&hex_digits(ring.len)),
            Part::Text(b" elem 0x"),
            Part::Text(&hex_digits(ring.elem)),
            Part::Text(b"\n"),
        ],
    );
}

/// Brings both touch rails up in the order the controller needs. Each rail that does not read
/// back at its stock voltage is enabled, then both are read back. A rail that is still wrong
/// after the write turns both rails off and stops the bring-up, so no rail is left half set.
fn log_channel_table(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
) {
    let table = with_rails(kernel, mailbox, sram, |channel| {
        (
            channel.table_entry(),
            channel.framework(),
            channel.plugins(),
        )
    });
    let (entry, framework, plugins) = match table {
        Ok((Ok(entry), Ok(framework), Ok(plugins))) => (entry, framework, plugins),
        Ok((Err(error), _, _)) | Ok((_, Err(error), _)) | Ok((_, _, Err(error))) => {
            return rails_refused(kernel, console, b"table not read", error);
        }
        Err(error) => return rails_refused(kernel, console, b"table not opened", error),
    };
    log_plugins(kernel, console, entry[2], &plugins);
    for (index, word) in entry.iter().enumerate() {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: channel 2 entry word "),
                Part::Number(index as u32),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(*word)),
                Part::Text(b"\n"),
            ],
        );
    }
    for (index, word) in framework.iter().enumerate() {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: framework word "),
                Part::Number(index as u32),
                Part::Text(b" 0x"),
                Part::Text(&hex_digits(*word)),
                Part::Text(b"\n"),
            ],
        );
    }
}

fn log_plugins(kernel: &mut Kernel, console: CapabilityHandle, owner: u32, plugins: &Plugins) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: plugin count 0x"),
            Part::Text(&hex_digits(plugins.count)),
            Part::Text(b" channel 2 owner 0x"),
            Part::Text(&hex_digits(owner)),
            Part::Text(b"\n"),
        ],
    );
    for (index, plugin) in plugins
        .entries
        .iter()
        .enumerate()
        .take(plugins.count as usize)
    {
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: plugin slot "),
                Part::Number(index as u32),
                Part::Text(b" id 0x"),
                Part::Text(&hex_digits(plugin.id)),
                Part::Text(b" attached 0x"),
                Part::Text(&hex_digits(plugin.is_attached)),
                Part::Text(b" stay 0x"),
                Part::Text(&hex_digits(plugin.stay_attached)),
                Part::Text(b" base 0x"),
                Part::Text(&hex_digits(plugin.base)),
                Part::Text(b" size 0x"),
                Part::Text(&hex_digits(plugin.size)),
                Part::Text(b" fw_name 0x"),
                Part::Text(&hex_digits(plugin.fw_name)),
                Part::Text(b"\n"),
            ],
        );
        let _ = match plugin.name {
            None => write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: plugin slot "),
                    Part::Number(index as u32),
                    Part::Text(b" names no firmware\n"),
                ],
            ),
            Some(name) => write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: plugin slot "),
                    Part::Number(index as u32),
                    Part::Text(b" name words 0x"),
                    Part::Text(&hex_digits(name[0])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(name[1])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(name[2])),
                    Part::Text(b" 0x"),
                    Part::Text(&hex_digits(name[3])),
                    Part::Text(b"\n"),
                ],
            ),
        };
    }
}

fn bring_up_touch_rails(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
) -> bool {
    log_channel_table(kernel, console, mailbox, sram);
    let rails = [rails::IO, rails::ANALOG];
    let before = match with_rails(kernel, mailbox, sram, |channel| {
        let tx = channel.tx_ring();
        let rx = channel.rx_ring();
        let doorbell = channel.doorbell_word();
        let discarded = channel.discarded_replies();
        let rx_before = channel.rx_snapshot();
        let exchanges = rails.map(|rail| rails::state(channel, rail));
        let after = AfterRequest {
            tx: channel.tx_ring(),
            element: channel.tx_element(0),
            mailbox: channel.mailbox(),
            doorbell_mailbox: channel.doorbell_mailbox(),
            status: channel.interrupt_status(),
        };
        (tx, rx, doorbell, discarded, rx_before, exchanges, after)
    }) {
        Ok((tx, rx, doorbell, discarded, rx_before, exchanges, after)) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: acpm channel discarded "),
                    Part::Number(discarded),
                    Part::Text(b" queued replies at open\n"),
                ],
            );
            log_ring(kernel, console, b"tx", tx);
            log_ring(kernel, console, b"rx", rx);
            log_rx_ring(
                kernel,
                console,
                b"touch",
                b"before first request",
                rx_before,
            );
            log_after_request(kernel, console, after);
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: channel 2 doorbell reg 0x"),
                    Part::Text(&hex_digits(DOORBELL_OFFSET)),
                    Part::Text(b" value 0x"),
                    Part::Text(&hex_digits(doorbell)),
                    Part::Text(b" per request\n"),
                ],
            );
            exchanges
        }
        Err(error) => {
            rails_refused(kernel, console, b"not opened", error);
            return false;
        }
    };
    for (rail, exchange) in rails.iter().zip(before) {
        log_reply(
            kernel,
            console,
            rail.name.as_bytes(),
            b"read",
            exchange.reply,
            exchange.rx,
        );
        let state = match exchange.outcome {
            Ok(state) => state,
            Err(error) => {
                rails_refused(kernel, console, b"not read", error);
                return false;
            }
        };
        log_rail(kernel, console, rail.name.as_bytes(), state);
        if rails::at_target(state, *rail) {
            continue;
        }
        let written = match with_rails(kernel, mailbox, sram, |channel| {
            rails::set(channel, *rail, true)
        }) {
            Ok(exchange) => exchange,
            Err(error) => {
                rails_refused(kernel, console, b"enable", error);
                return false;
            }
        };
        log_reply(
            kernel,
            console,
            rail.name.as_bytes(),
            b"write",
            written.reply,
            written.rx,
        );
        if let Err(error) = written.outcome {
            rails_refused(kernel, console, b"enable", error);
            return false;
        }
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: rail "),
                Part::Text(rail.name.as_bytes()),
                Part::Text(b" enable written\n"),
            ],
        );
        let _ = kernel.wait_ms(RAIL_STEP_MS);
    }
    let after = with_rails(kernel, mailbox, sram, |channel| {
        rails.map(|rail| rails::state(channel, rail))
    });
    let after = match after {
        Ok(exchanges) => exchanges,
        Err(error) => {
            rails_refused(kernel, console, b"readback not opened", error);
            return false;
        }
    };
    let mut ready = true;
    for (rail, exchange) in rails.iter().zip(after) {
        log_reply(
            kernel,
            console,
            rail.name.as_bytes(),
            b"readback",
            exchange.reply,
            exchange.rx,
        );
        let state = match exchange.outcome {
            Ok(state) => state,
            Err(error) => {
                rails_refused(kernel, console, b"readback not read", error);
                return false;
            }
        };
        log_rail(kernel, console, rail.name.as_bytes(), state);
        ready &= rails::at_target(state, *rail);
    }
    if !ready {
        match with_rails(kernel, mailbox, sram, |channel| {
            rails.map(|rail| rails::set(channel, rail, false))
        }) {
            Ok(exchanges) => {
                for (rail, exchange) in rails.iter().zip(exchanges) {
                    log_reply(
                        kernel,
                        console,
                        rail.name.as_bytes(),
                        b"write off",
                        exchange.reply,
                        exchange.rx,
                    );
                }
            }
            Err(error) => rails_refused(kernel, console, b"off not opened", error),
        }
        write(
            kernel,
            console,
            &[Part::Text(
                b"sec_ts: touch rails did not read back at target; both turned off\n",
            )],
        );
    }
    ready
}

/// One device-id read with the line not consulted, logged whatever it returns. The boot wait
/// below still runs and reads only while the line is low.
fn probe_device_id(kernel: &mut Kernel, console: CapabilityHandle, window: &CapabilityHandle) {
    let mut id = [0u8; DEVICE_ID_BYTES];
    match read_chip(kernel, window, OPCODE_DEVICE_ID, &mut id) {
        Ok(_) => log_bytes(kernel, console, b"sec_ts: ungated device id", &id),
        Err(error) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"sec_ts: ungated device id refused, "),
                    Part::Text(short_kind(error)),
                    Part::Text(b"\n"),
                ],
            );
        }
    }
}

fn command(kernel: &mut Kernel, window: &CapabilityHandle, opcode: u8) -> Result<(), BusError> {
    bus(kernel, window).send(CHIP_ADDRESS, &[opcode], true)
}

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let source = require(&mut kernel, CAPABILITY_INPUT_DRIVER);
    let authority = require(&mut kernel, CAPABILITY_DT_IRQ_FIRST);
    let pins = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let usi = require(&mut kernel, CAPABILITY_DT_REGION_3);
    let bus_pins = require(&mut kernel, CAPABILITY_DT_REGION_4);
    let peric0 = require(&mut kernel, CAPABILITY_DT_REGION_5);
    let cmu = require(&mut kernel, CAPABILITY_DT_REGION_6);
    let acpm_ipc = require(&mut kernel, CAPABILITY_DT_REGION_7);
    let acpm_sram = require(&mut kernel, CAPABILITY_DT_REGION_8);
    log_clock_tree(&mut kernel, console, &peric0, &cmu);

    for record in event::axis_records() {
        let Ok(bytes) = record.to_bytes() else {
            fail(&mut kernel, console, b"sec_ts: touch axis record refused\n");
        };
        if kernel.input_source_submit(&source, &bytes).status != 0 {
            fail(&mut kernel, console, b"sec_ts: touch axis not accepted\n");
        }
    }

    let mut interrupt = CapabilityHandle::empty();
    if kernel
        .device_tree_interrupt_open(&authority, &mut interrupt)
        .status
        != 0
    {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the touch interrupt was refused\n",
        );
    }

    log_eint_banks(&mut kernel, console, &pins, b"before arm");
    let armed = bank::arm(
        &mut Window {
            kernel: &mut kernel,
            window: &pins,
        },
        GPA1,
        TOUCH_PIN,
        TRIGGER_LOW_LEVEL,
    );
    if !armed {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the touch pin could not be armed\n",
        );
    }

    log_eint_banks(&mut kernel, console, &pins, b"after arm");
    log_touch_pull(&mut kernel, console, &pins);
    if !bring_up_touch_rails(&mut kernel, console, &acpm_ipc, &acpm_sram) {
        fail(
            &mut kernel,
            console,
            b"sec_ts: touch rails not up; the controller is not probed\n",
        );
    }
    let _ = kernel.wait_ms(RAIL_RAMP_MS);
    if !select_bus(&mut kernel, console, &usi, &bus_pins) {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the touch bus could not be selected\n",
        );
    }
    if let Err(error) = bus(&mut kernel, &window).start() {
        bus_refused(&mut kernel, console, &window, b"controller start", error);
    }
    let [fs1, fs2, fs3] = bus_reg::FS_TIMING;
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"sec_ts: bus timing FS1 0x"),
            Part::Text(&hex_digits(fs1)),
            Part::Text(b" FS2 0x"),
            Part::Text(&hex_digits(fs2)),
            Part::Text(b" FS3 0x"),
            Part::Text(&hex_digits(fs3)),
            Part::Text(b" at an assumed 200 MHz IPCLK\n"),
        ],
    );
    let _ = kernel.wait_ms(PROBE_SETTLE_MS);
    probe_device_id(&mut kernel, console, &window);
    if let Err(last) = await_boot(&mut kernel, console, &pins, &window) {
        log_bytes(&mut kernel, console, b"sec_ts: last event", &last);
        write(
            &mut kernel,
            console,
            &[Part::Text(
                b"sec_ts: boot complete not seen, reading the device id anyway\n",
            )],
        );
    }
    log_registers(&mut kernel, console, &window);
    let mut id = [0u8; DEVICE_ID_BYTES];
    if let Err(error) = read_chip(&mut kernel, &window, OPCODE_DEVICE_ID, &mut id) {
        bus_refused(&mut kernel, console, &window, b"device id read", error);
    }
    let fifo = kernel
        .region_read(&window, u64::from(bus_reg::FIFO_STATUS), 4)
        .result as u32;
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"sec_ts: device id read "),
            Part::Number(DEVICE_ID_BYTES as u32),
            Part::Text(b" bytes, fifo status 0x"),
            Part::Text(&hex_digits(fifo)),
            Part::Text(b"\n"),
        ],
    );
    log_bytes(&mut kernel, console, b"sec_ts: device id bytes", &id);
    if id[..CHIP_ID.len()] != CHIP_ID {
        fail_with(
            &mut kernel,
            console,
            b"sec_ts: the chip id is not SE7a\n",
            EXIT_CHIP_ID,
        );
    }
    let mut version = [0u8; IMAGE_VERSION_BYTES];
    if let Err(error) = read_chip(&mut kernel, &window, OPCODE_IMAGE_VERSION, &mut version) {
        bus_refused(
            &mut kernel,
            console,
            &window,
            b"firmware version read",
            error,
        );
    }
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"sec_ts: id "),
            Part::Text(&CHIP_ID[..]),
            Part::Text(b" fw "),
            Part::Number(u32::from(version[0])),
            Part::Text(b"."),
            Part::Number(u32::from(version[1])),
            Part::Text(b"."),
            Part::Number(u32::from(version[2])),
            Part::Text(b"."),
            Part::Number(u32::from(version[3])),
            Part::Text(b"\n"),
        ],
    );
    if let Err(error) = command(&mut kernel, &window, OPCODE_CLEAR_EVENT_STACK) {
        bus_refused(&mut kernel, console, &window, b"clear event stack", error);
    }
    let mut functions = [0u8; 2];
    if let Err(error) = read_chip(
        &mut kernel,
        &window,
        OPCODE_SET_TOUCHFUNCTION,
        &mut functions,
    ) {
        bus_refused(
            &mut kernel,
            console,
            &window,
            b"read touch functions",
            error,
        );
    }
    let enabled = u16::from_le_bytes(functions) | TOUCH_DEFAULT_ENABLE;
    let [low, high] = enabled.to_le_bytes();
    if let Err(error) =
        bus(&mut kernel, &window).send(CHIP_ADDRESS, &[OPCODE_SET_TOUCHFUNCTION, low, high], true)
    {
        bus_refused(&mut kernel, console, &window, b"set touch functions", error);
    }
    if let Err(error) = command(&mut kernel, &window, OPCODE_SENSE_ON) {
        bus_refused(&mut kernel, console, &window, b"sense on", error);
    }
    declare_ready(&mut kernel, console);

    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        fail(&mut kernel, console, b"sec_ts: no wait object\n");
    }
    let registration = WaitRegistration {
        wait,
        subject: interrupt,
        key: 0,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_INTERRUPT,
    };
    if kernel.wait_register(&registration).status != 0 {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the touch interrupt could not be waited on\n",
        );
    }

    let mut contacts = Contacts::default();
    let mut interrupts_seen = false;
    let mut polling = false;
    let mut irqs: u32 = 0;
    let sensed_at = clock();
    let first_deadline = sensed_at + FIRST_INTERRUPT_WAIT_MS as u64 * NANOS_PER_MILLI;
    let mut next_report = sensed_at + REPORT_INTERVAL_NS;
    let mut fifo_polled = false;
    loop {
        let mut events = [WaitEvent::empty(); 1];
        let until_report = (next_report.saturating_sub(clock()) / NANOS_PER_MILLI).max(1) as i64;
        let timeout = if polling {
            POLL_INTERVAL_MS.min(until_report)
        } else if interrupts_seen {
            until_report
        } else {
            (first_deadline.saturating_sub(clock()) / NANOS_PER_MILLI)
                .max(1)
                .min(until_report as u64) as i64
        };
        let reply = kernel.wait(&wait, &mut events, timeout);
        if reply.status != 0 {
            fail(&mut kernel, console, b"sec_ts: wait failed\n");
        }
        let woke = reply.result != 0 && events[0].status == WAIT_STATUS_READY;
        if woke {
            irqs += 1;
            interrupts_seen = true;
            polling = false;
        } else if !interrupts_seen && !polling && clock() >= first_deadline {
            polling = true;
            write(
                &mut kernel,
                console,
                &[Part::Text(
                    b"sec_ts: no touch interrupt; polling the event queue\n",
                )],
            );
        }
        if woke || polling {
            drain(&mut kernel, console, &window, &source, &mut contacts);
        }
        if kernel.interrupt_acknowledge(&interrupt).status != 0 {
            fail(
                &mut kernel,
                console,
                b"sec_ts: the touch interrupt could not be acknowledged\n",
            );
        }
        if clock() >= next_report {
            next_report += REPORT_INTERVAL_NS;
            log_irq_state(&mut kernel, console, &pins, irqs);
        }
        if !fifo_polled && clock() >= sensed_at + FIFO_POLL_AFTER_NS {
            fifo_polled = true;
            poll_fifo(&mut kernel, console, &window, &source, &mut contacts);
        }
    }
}

/// Logs the IRQs the driver has woken on, the touch line level and the wakeup pend and mask
/// words of GPA1, which carry the touch pin's EINT bit.
fn log_irq_state(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    pins: &CapabilityHandle,
    irqs: u32,
) {
    let line = touch_line(kernel, pins);
    let (mask, pend) = {
        let mut window = Window {
            kernel: &mut *kernel,
            window: pins,
        };
        (
            window.get(GPA1.wakeup_mask()),
            window.get(GPA1.wakeup_pend()),
        )
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: irq count "),
            Part::Number(irqs),
            Part::Text(b" touch line "),
            Part::Text(match line {
                Some(Level::High) => b"high",
                Some(Level::Low) => b"low",
                None => b"unknown",
            }),
            Part::Text(b" eint mask 0x"),
            Part::Text(&hex_text(mask)),
            Part::Text(b" pend 0x"),
            Part::Text(&hex_text(pend)),
            Part::Text(b"\n"),
        ],
    );
}

/// One event read, made whether or not an interrupt came: logs the left event count, which the
/// stock driver reads from the last byte, and the event's meaning and bytes.
fn poll_fifo(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    source: &CapabilityHandle,
    contacts: &mut Contacts,
) {
    let mut record = [0u8; EVENT_BYTES];
    if read_chip(kernel, window, OPCODE_READ_ONE_EVENT, &mut record).is_err() {
        write(
            kernel,
            console,
            &[Part::Text(b"sec_ts: fifo poll refused\n")],
        );
        return;
    }
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: fifo poll left 0x"),
            Part::Text(&hex_digits(u32::from(record[7] & 0x3F))),
            Part::Text(b"\n"),
        ],
    );
    log_bytes(kernel, console, event::describe(&record), &record);
    if let Some(touch) = event::decode(&record) {
        report(kernel, console, source, contacts, touch);
    }
}

/// Tells the supervisor the driver is sensing. The control grant is optional; without it the
/// driver runs unsupervised and says so.
fn declare_ready(kernel: &mut Kernel, console: CapabilityHandle) {
    let Some(control) = granted(kernel, CAPABILITY_SERVICE_CONTROL) else {
        write(
            kernel,
            console,
            &[Part::Text(b"sec_ts: no service control; ready not sent\n")],
        );
        return;
    };
    if !send_service(kernel, &control, &ServiceMessage::ready()) {
        write(
            kernel,
            console,
            &[Part::Text(b"sec_ts: ready not sent to the supervisor\n")],
        );
    }
}

#[derive(Default)]
struct Contacts {
    last_move_log: [u64; CONTACTS],
    moves_logged: u32,
    undecoded_logged: u32,
    failed_reads: u32,
}

fn drain(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    source: &CapabilityHandle,
    contacts: &mut Contacts,
) {
    for _ in 0..EVENTS_PER_INTERRUPT {
        let mut record = [0u8; EVENT_BYTES];
        if read_chip(kernel, window, OPCODE_READ_ONE_EVENT, &mut record).is_err() {
            contacts.failed_reads += 1;
            if contacts.failed_reads == FAILED_READS_LIMIT {
                fail(kernel, console, b"sec_ts: events could not be read\n");
            }
            return;
        }
        contacts.failed_reads = 0;
        if record == [0u8; EVENT_BYTES] {
            return;
        }
        match event::decode(&record) {
            Some(touch) => report(kernel, console, source, contacts, touch),
            None => {
                if contacts.undecoded_logged < UNDECODED_LOGGED {
                    contacts.undecoded_logged += 1;
                    log_bytes(kernel, console, event::describe(&record), &record);
                }
            }
        }
    }
}

fn report(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    source: &CapabilityHandle,
    contacts: &mut Contacts,
    touch: Touch,
) {
    let slot = usize::from(touch.contact);
    let touching = touch.action != Action::Release;
    let edge: &[u8] = match touch.action {
        Action::Press => b"down",
        Action::Move => b"move",
        Action::Release => b"up",
    };
    let now = clock();
    let logged = touch.action != Action::Move
        || contacts.moves_logged < FIRST_MOVES_LOGGED
        || now.saturating_sub(contacts.last_move_log[slot]) >= MOVE_LOG_INTERVAL_NS;
    if logged {
        if touch.action == Action::Move {
            contacts.moves_logged += 1;
            contacts.last_move_log[slot] = now;
        }
        write(
            kernel,
            console,
            &[
                Part::Text(b"sec_ts: touch "),
                Part::Number(u32::from(touch.contact)),
                Part::Text(b" "),
                Part::Text(edge),
                Part::Text(b" "),
                Part::Number(u32::from(touch.x)),
                Part::Text(b" "),
                Part::Number(u32::from(touch.y)),
                Part::Text(b"\n"),
            ],
        );
    }
    let record = SourceRecord::Touch {
        device: INPUT_DEVICE_SOURCE_FIRST,
        contact: touch.contact,
        x: touch.x,
        y: touch.y,
        touching,
    };
    let Ok(bytes) = record.to_bytes() else {
        fail(kernel, console, b"sec_ts: touch record refused\n");
    };
    if kernel.input_source_submit(source, &bytes).status != 0 {
        fail(kernel, console, b"sec_ts: touch record not accepted\n");
    }
}

artery_program::entry!(main);
