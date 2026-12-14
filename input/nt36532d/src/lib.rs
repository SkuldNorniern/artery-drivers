#![cfg_attr(not(test), no_std)]

pub mod mtspi;
pub mod nt36532;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::mtspi::master::{Error, Master, Registers};
use crate::nt36532::firmware;
use crate::nt36532::read;
use crate::nt36532::report::{self, Contacts, FINGER_SLOTS, MAX_X, MAX_Y, READ_BYTES};
use artery_abi::capability::{
    CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2,
    CAPABILITY_INPUT_DRIVER,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::{SourceRecord, TOUCH_AXIS_X, TOUCH_AXIS_Y};
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent,
    WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::time;
use artery_program::{Kernel, exit, granted, kernel, require};
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;
use controlport::channel::send_service;
use firmwareport::client;
use firmwareport::message::Request;

/// DIN register offset and bit of a pin in the MT6897 pinctrl window, from the din range table of
/// the stock pinctrl module. The touch line is GPIO9; the panel variant line is GPIO184.
#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const TOUCH_LINE: (u64, u32) = (0x200, 9);
const PANEL_VARIANT_LINE: (u64, u32) = (0x250, 24);
/// The touch line is active low (`novatek,irq-gpio` flags 0x2001): low means the controller has a
/// report.
const ASSERTED_LEVEL_HIGH: bool = false;
const WAIT_MS: i64 = 1000;
/// Reports read per interrupt. A line still asserted after them wakes the wait again.
const REPORTS_PER_INTERRUPT: u32 = 16;
/// Failed transfers in a row before the driver gives up.
const FAILED_READS_LIMIT: u32 = 8;

/// The last position of each finger that is down, so a finger missing from a report is released
/// where it was last seen.
type Down = [Option<(u16, u16)>; FINGER_SLOTS];

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8]) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    let body = message.strip_suffix(b"\n").unwrap_or(message);
    let _ = kernel.input_driver_reason(body);
    exit(kernel, 1)
}

/// Four-byte register window of the SPI controller, read and written through the kernel.
struct SpiWindow<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl Registers for SpiWindow<'_> {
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

fn spi<'a>(
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
) -> Master<SpiWindow<'a>, fn() -> u64> {
    Master::new(SpiWindow { kernel, window }, clock)
}

/// Reads one pin of the pinctrl window: `Some(true)` is high, `None` when the window refused.
fn pin_high(
    kernel: &mut Kernel,
    pins: &CapabilityHandle,
    (offset, bit): (u64, u32),
) -> Option<bool> {
    let reply = kernel.region_read(pins, offset, 4);
    (reply.status == 0).then(|| (reply.result as u32 >> bit) & 1 != 0)
}

fn touch_asserted(kernel: &mut Kernel, pins: &CapabilityHandle) -> Option<bool> {
    pin_high(kernel, pins, TOUCH_LINE).map(|high| high == ASSERTED_LEVEL_HIGH)
}

fn level_name(level: Option<bool>) -> &'static [u8] {
    match level {
        Some(true) => b"high",
        Some(false) => b"low",
        None => b"unreadable",
    }
}

fn submit(kernel: &mut Kernel, source: &CapabilityHandle, record: SourceRecord) -> bool {
    let Ok(bytes) = record.to_bytes() else {
        return false;
    };
    kernel.input_source_submit(source, &bytes).status == 0
}

fn axis_records() -> [SourceRecord; 2] {
    [(TOUCH_AXIS_X, MAX_X), (TOUCH_AXIS_Y, MAX_Y)].map(|(axis, max)| SourceRecord::TouchAxis {
        device: INPUT_DEVICE_SOURCE_FIRST,
        axis,
        min: 0,
        max,
    })
}

fn touch(contact: usize, x: u16, y: u16, touching: bool) -> SourceRecord {
    SourceRecord::Touch {
        device: INPUT_DEVICE_SOURCE_FIRST,
        contact: contact as u16,
        x,
        y,
        touching,
    }
}

/// Submits one parsed report: each finger in it is a touch at its position, and each finger that
/// was down and is absent is released at its last position. Returns false when the kernel refused
/// a record.
fn submit_frame(
    kernel: &mut Kernel,
    source: &CapabilityHandle,
    down: &mut Down,
    contacts: &Contacts,
) -> bool {
    let mut seen = [false; FINGER_SLOTS];
    for contact in contacts.iter() {
        let slot = usize::from(contact.slot);
        seen[slot] = true;
        down[slot] = Some((contact.x, contact.y));
        if !submit(kernel, source, touch(slot, contact.x, contact.y, true)) {
            return false;
        }
    }
    for (slot, was_seen) in seen.iter().enumerate() {
        if *was_seen {
            continue;
        }
        let Some((x, y)) = down[slot].take() else {
            continue;
        };
        if !submit(kernel, source, touch(slot, x, y, false)) {
            return false;
        }
    }
    true
}

/// Reads reports while the touch line is asserted, up to `REPORTS_PER_INTERRUPT`. A report that
/// fails its checksum is dropped; the next report carries the state of every finger.
fn drain(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    pins: &CapabilityHandle,
    spi_window: &CapabilityHandle,
    source: &CapabilityHandle,
    down: &mut Down,
    failed_reads: &mut u32,
) {
    for _ in 0..REPORTS_PER_INTERRUPT {
        match touch_asserted(kernel, pins) {
            Some(true) => {}
            Some(false) => return,
            None => fail(kernel, console, b"nt36532: touch line could not be read\n"),
        }
        let mut buffer = [0u8; READ_BYTES];
        if let Err(error) = read::report(&mut spi(kernel, spi_window), &mut buffer) {
            let message: &[u8] = if error == Error::Timeout {
                b"nt36532: SPI read timed out\n"
            } else {
                b"nt36532: SPI read failed\n"
            };
            write(kernel, console, &[Part::Text(message)]);
            *failed_reads += 1;
            if *failed_reads == FAILED_READS_LIMIT {
                fail(kernel, console, b"nt36532: reports could not be read\n");
            }
            return;
        }
        *failed_reads = 0;
        let Ok(contacts) = report::parse(&buffer[1..]) else {
            continue;
        };
        if !submit_frame(kernel, source, down, &contacts) {
            fail(kernel, console, b"nt36532: touch record not accepted\n");
        }
    }
}

/// Requests the touch blob by name and logs whether it passes the end-flag check. The blob is not
/// given to the controller here; a failed request is logged and the touch path still runs.
fn touch_firmware(kernel: &mut Kernel, console: CapabilityHandle) {
    let session = capability_service_connector(1)
        .and_then(|capability| granted(kernel, capability))
        .and_then(|connector| client::open_session(kernel, &connector));
    let Some(session) = session else {
        write(
            kernel,
            console,
            &[Part::Text(b"nt36532: firmware service unavailable\n")],
        );
        return;
    };
    let request = Request {
        chip: firmware::CHIP,
        role: firmware::ROLE,
        version: firmware::VERSION,
    };
    match client::fetch(kernel, &session, &request) {
        Ok(blob) => {
            let tail: &[u8] = if firmware::check(blob).is_ok() {
                b" bytes, end flag NVT\n"
            } else {
                b" bytes, end flag missing\n"
            };
            write(
                kernel,
                console,
                &[
                    Part::Text(b"nt36532: touch firmware nt36532-touch@1 loaded, "),
                    Part::Number(blob.len() as u32),
                    Part::Text(tail),
                ],
            );
        }
        Err(reason) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"nt36532: touch firmware not loaded: "),
                    Part::Text(reason.as_bytes()),
                    Part::Text(b"\n"),
                ],
            );
        }
    }
}

fn declare_ready(kernel: &mut Kernel, console: CapabilityHandle) {
    let Some(control) = granted(kernel, CAPABILITY_SERVICE_CONTROL) else {
        write(
            kernel,
            console,
            &[Part::Text(b"nt36532: no service control; ready not sent\n")],
        );
        return;
    };
    if !send_service(kernel, &control, &ServiceMessage::ready()) {
        write(
            kernel,
            console,
            &[Part::Text(b"nt36532: ready not sent to the supervisor\n")],
        );
    }
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let spi_window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let pins = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let source = require(&mut kernel, CAPABILITY_INPUT_DRIVER);
    let authority = require(&mut kernel, CAPABILITY_DT_IRQ_FIRST);

    for record in axis_records() {
        if !submit(&mut kernel, &source, record) {
            fail(&mut kernel, console, b"nt36532: touch axis not accepted\n");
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
            b"nt36532: the touch interrupt was refused\n",
        );
    }

    let variant = pin_high(&mut kernel, &pins, PANEL_VARIANT_LINE);
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"nt36532: panel variant line GPIO184 "),
            Part::Text(level_name(variant)),
            Part::Text(b"; variant unmapped, no variant firmware requested\n"),
        ],
    );
    write(
        &mut kernel,
        console,
        &[Part::Text(
            b"nt36532: pen reports are not decoded; the pen is unsupported\n",
        )],
    );
    touch_firmware(&mut kernel, console);

    if spi(&mut kernel, &spi_window).reset().is_err() {
        fail(
            &mut kernel,
            console,
            b"nt36532: the SPI controller could not be reset\n",
        );
    }
    declare_ready(&mut kernel, console);

    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        fail(&mut kernel, console, b"nt36532: no wait object\n");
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
            b"nt36532: the touch interrupt could not be waited on\n",
        );
    }

    let mut down: Down = [None; FINGER_SLOTS];
    let mut failed_reads = 0u32;
    loop {
        let mut events = [WaitEvent::empty(); 1];
        let reply = kernel.wait(&wait, &mut events, WAIT_MS);
        if reply.status != 0 {
            fail(&mut kernel, console, b"nt36532: wait failed\n");
        }
        if reply.result != 0 && events[0].status == WAIT_STATUS_READY {
            drain(
                &mut kernel,
                console,
                &pins,
                &spi_window,
                &source,
                &mut down,
                &mut failed_reads,
            );
        }
        if kernel.interrupt_acknowledge(&interrupt).status != 0 {
            fail(
                &mut kernel,
                console,
                b"nt36532: the touch interrupt could not be acknowledged\n",
            );
        }
    }
}
