#![no_main]
#![no_std]

use artery_panic as _;

use artery_abi::capability::CAPABILITY_INPUT_DRIVER;
use artery_abi::capability::{CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::SourceRecord;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TIMEOUT_NONE,
    WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use hsi2c::master::{Error as BusError, Master, Registers};
use sec_tsd::event::{self, Action, EVENT_BYTES, Touch};

const CHIP_ADDRESS: u8 = 0x48;
const CHIP_ID: [u8; 4] = *b"SE7a";
const OPCODE_SENSE_ON: u8 = 0x10;
const OPCODE_DEVICE_ID: u8 = 0x22;
const OPCODE_READ_ONE_EVENT: u8 = 0x60;
const OPCODE_IMAGE_VERSION: u8 = 0xA5;
const DEVICE_ID_BYTES: usize = 5;
const IMAGE_VERSION_BYTES: usize = 4;
const EVENTS_PER_INTERRUPT: usize = 16;
const CONTACTS: usize = 16;
const MOVE_LOG_INTERVAL_NS: u64 = 100_000_000;

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8]) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, 1)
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

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

fn bus<'a>(
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
) -> Master<Region<'a>, fn() -> u64> {
    Master::new(Region { kernel, window }, clock)
}

fn read_chip(
    kernel: &mut Kernel,
    window: &CapabilityHandle,
    opcode: u8,
    out: &mut [u8],
) -> Result<(), BusError> {
    let mut master = bus(kernel, window);
    master.send(CHIP_ADDRESS, &[opcode], false)?;
    master.receive(CHIP_ADDRESS, out, true)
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

    if bus(&mut kernel, &window).start().is_err() {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the i2c controller did not start\n",
        );
    }
    let mut id = [0u8; DEVICE_ID_BYTES];
    if read_chip(&mut kernel, &window, OPCODE_DEVICE_ID, &mut id).is_err()
        || id[..CHIP_ID.len()] != CHIP_ID
    {
        fail(&mut kernel, console, b"sec_ts: the chip id is not SE7a\n");
    }
    let mut version = [0u8; IMAGE_VERSION_BYTES];
    if read_chip(&mut kernel, &window, OPCODE_IMAGE_VERSION, &mut version).is_err() {
        fail(
            &mut kernel,
            console,
            b"sec_ts: the firmware version could not be read\n",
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
    if command(&mut kernel, &window, OPCODE_SENSE_ON).is_err() {
        fail(&mut kernel, console, b"sec_ts: sense on was refused\n");
    }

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
    loop {
        let mut events = [WaitEvent::empty(); 1];
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            fail(&mut kernel, console, b"sec_ts: wait failed\n");
        }
        if events[0].status == WAIT_STATUS_READY {
            drain(&mut kernel, console, &window, &source, &mut contacts);
        }
        if kernel.interrupt_acknowledge(&interrupt).status != 0 {
            fail(
                &mut kernel,
                console,
                b"sec_ts: the touch interrupt could not be acknowledged\n",
            );
        }
    }
}

#[derive(Default)]
struct Contacts {
    last_move_log: [u64; CONTACTS],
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
            fail(kernel, console, b"sec_ts: an event could not be read\n");
        }
        if record == [0u8; EVENT_BYTES] {
            return;
        }
        if let Some(touch) = event::decode(&record) {
            report(kernel, console, source, contacts, touch);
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
        || now.saturating_sub(contacts.last_move_log[slot]) >= MOVE_LOG_INTERVAL_NS;
    if logged {
        if touch.action == Action::Move {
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
