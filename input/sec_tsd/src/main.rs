#![no_main]
#![no_std]

use artery_panic as _;

use acpm::channel::Error as AcpmError;
use acpm::rail;
use acpm::regulator::RailState;
use artery_abi::capability::CAPABILITY_INPUT_DRIVER;
use artery_abi::capability::{
    CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2,
    CAPABILITY_DT_REGION_3, CAPABILITY_DT_REGION_4, CAPABILITY_DT_REGION_7, CAPABILITY_DT_REGION_8,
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
use eint::bank::{self, GPA1, Level, Registers as PinRegisters, TRIGGER_LOW_LEVEL, with_pin_field};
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
const UNDECODED_LOGGED: u32 = 2;
/// Interval of the touch summary line.
const SUMMARY_INTERVAL_NS: u64 = 2_000_000_000;
const IRQ_LOG_INTERVAL_NS: u64 = 10_000_000_000;
const NANOS_PER_MILLI: u64 = 1_000_000;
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
    let mut high_polls = 0u32;
    for attempt in 0..BOOT_TRIES {
        let line = touch_line(kernel, pins);
        if line == Some(Level::Low) {
            high_polls = 0;
            let result = read_chip(kernel, window, OPCODE_READ_ONE_EVENT, &mut last);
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

fn bring_up_touch_rails(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
) -> bool {
    let rails = [rails::IO, rails::ANALOG];
    let before = match with_rails(kernel, mailbox, sram, |channel| {
        rails.map(|rail| rail::state(channel, rail))
    }) {
        Ok(states) => states,
        Err(error) => {
            rails_refused(kernel, console, b"not opened", error);
            return false;
        }
    };
    for (rail, state) in rails.iter().zip(before) {
        let state = match state {
            Ok(state) => state,
            Err(error) => {
                rails_refused(kernel, console, b"not read", error);
                return false;
            }
        };
        log_rail(kernel, console, rail.name.as_bytes(), state);
        if rail::at_target(state, *rail) {
            continue;
        }
        match with_rails(kernel, mailbox, sram, |channel| {
            rail::set(channel, *rail, true)
        }) {
            Ok(Ok(())) => {}
            Ok(Err(error)) | Err(error) => {
                rails_refused(kernel, console, b"enable", error);
                return false;
            }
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
    let after = match with_rails(kernel, mailbox, sram, |channel| {
        rails.map(|rail| rail::state(channel, rail))
    }) {
        Ok(states) => states,
        Err(error) => {
            rails_refused(kernel, console, b"readback not opened", error);
            return false;
        }
    };
    let mut ready = true;
    for (rail, state) in rails.iter().zip(after) {
        let state = match state {
            Ok(state) => state,
            Err(error) => {
                rails_refused(kernel, console, b"readback not read", error);
                return false;
            }
        };
        log_rail(kernel, console, rail.name.as_bytes(), state);
        ready &= rail::at_target(state, *rail);
    }
    if !ready {
        if let Err(error) = with_rails(kernel, mailbox, sram, |channel| {
            for rail in rails {
                rail::set(channel, rail, false)?;
            }
            Ok::<(), AcpmError>(())
        })
        .and_then(|outcome| outcome)
        {
            rails_refused(kernel, console, b"off", error);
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

fn command(kernel: &mut Kernel, window: &CapabilityHandle, opcode: u8) -> Result<(), BusError> {
    bus(kernel, window).send(CHIP_ADDRESS, &[opcode], true)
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

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let source = require(&mut kernel, CAPABILITY_INPUT_DRIVER);
    let authority = require(&mut kernel, CAPABILITY_DT_IRQ_FIRST);
    let pins = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let usi = require(&mut kernel, CAPABILITY_DT_REGION_3);
    let bus_pins = require(&mut kernel, CAPABILITY_DT_REGION_4);
    let acpm_ipc = require(&mut kernel, CAPABILITY_DT_REGION_7);
    let acpm_sram = require(&mut kernel, CAPABILITY_DT_REGION_8);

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
    let sensed_at = clock();
    let first_deadline = sensed_at + FIRST_INTERRUPT_WAIT_MS as u64 * NANOS_PER_MILLI;
    let mut next_summary = sensed_at + SUMMARY_INTERVAL_NS;
    let mut irqs = 0u32;
    let mut next_irq_log = sensed_at + IRQ_LOG_INTERVAL_NS;
    loop {
        let mut events = [WaitEvent::empty(); 1];
        let until_summary = (next_summary.saturating_sub(clock()) / NANOS_PER_MILLI).max(1) as i64;
        let timeout = if polling {
            POLL_INTERVAL_MS.min(until_summary)
        } else if interrupts_seen {
            until_summary
        } else {
            (first_deadline.saturating_sub(clock()) / NANOS_PER_MILLI)
                .max(1)
                .min(until_summary as u64) as i64
        };
        let reply = kernel.wait(&wait, &mut events, timeout);
        if reply.status != 0 {
            fail(&mut kernel, console, b"sec_ts: wait failed\n");
        }
        let woke = reply.result != 0 && events[0].status == WAIT_STATUS_READY;
        if woke {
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
        if woke {
            irqs = irqs.saturating_add(1);
        }
        if woke || polling {
            drain(&mut kernel, console, &window, &source, &mut contacts);
            // The touch line is level low while the controller holds events. The pending bit
            // follows the line, so it is cleared only after the FIFO is drained: a line still low
            // then latches it again and wakes the loop for the rest.
            if !bank::clear_pending(
                &mut Window {
                    kernel: &mut kernel,
                    window: &pins,
                },
                GPA1,
                TOUCH_PIN,
            ) {
                fail(
                    &mut kernel,
                    console,
                    b"sec_ts: the touch pending bit could not be cleared\n",
                );
            }
        }
        if kernel.interrupt_acknowledge(&interrupt).status != 0 {
            fail(
                &mut kernel,
                console,
                b"sec_ts: the touch interrupt could not be acknowledged\n",
            );
        }
        if clock() >= next_summary {
            next_summary += SUMMARY_INTERVAL_NS;
            log_summary(&mut kernel, console, &mut contacts);
        }
        if clock() >= next_irq_log {
            next_irq_log += IRQ_LOG_INTERVAL_NS;
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"sec_ts: touch irq count "),
                    Part::Number(irqs),
                    Part::Text(b"\n"),
                ],
            );
        }
    }
}

/// Logs the touches counted since the last summary, and starts the count again. A summary with
/// no touches is not logged.
fn log_summary(kernel: &mut Kernel, console: CapabilityHandle, contacts: &mut Contacts) {
    let counts = contacts.counts;
    contacts.counts = Counts::default();
    if counts.downs == 0 && counts.moves == 0 && counts.ups == 0 {
        return;
    }
    write(
        kernel,
        console,
        &[
            Part::Text(b"sec_ts: touch summary down "),
            Part::Number(counts.downs),
            Part::Text(b" move "),
            Part::Number(counts.moves),
            Part::Text(b" up "),
            Part::Number(counts.ups),
            Part::Text(b"\n"),
        ],
    );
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

#[derive(Clone, Copy, Default)]
struct Counts {
    downs: u32,
    moves: u32,
    ups: u32,
}

#[derive(Default)]
struct Contacts {
    counts: Counts,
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
            None if event::is_informational(&record) => {}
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
    let touching = touch.action != Action::Release;
    match touch.action {
        Action::Press => contacts.counts.downs += 1,
        Action::Move => contacts.counts.moves += 1,
        Action::Release => contacts.counts.ups += 1,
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
