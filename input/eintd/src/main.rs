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
use artery_program::{Kernel, exit, kernel, require};
use eintd::keys::{KEY_COUNT, KEYS, Key, both_edges_trigger, eint_function, is_pressed, report};

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8]) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, 1)
}

fn read(kernel: &mut Kernel, window: &CapabilityHandle, offset: u64) -> Option<u32> {
    let reply = kernel.region_read(window, offset, 4);
    (reply.status == 0).then_some(reply.result as u32)
}

fn write_register(kernel: &mut Kernel, window: &CapabilityHandle, offset: u64, value: u32) -> bool {
    kernel
        .region_write(window, offset, 4, u64::from(value))
        .status
        == 0
}

fn update(
    kernel: &mut Kernel,
    window: &CapabilityHandle,
    offset: u64,
    edit: impl FnOnce(u32) -> u32,
) -> bool {
    read(kernel, window, offset)
        .is_some_and(|value| write_register(kernel, window, offset, edit(value)))
}

fn arm(kernel: &mut Kernel, window: &CapabilityHandle, key: &Key) -> bool {
    let pin = key.pin;
    let bank = key.bank;
    update(kernel, window, bank.wakeup_con(), |value| {
        both_edges_trigger(value, pin)
    }) && update(kernel, window, bank.con(), |value| {
        eint_function(value, pin)
    }) && write_register(kernel, window, bank.wakeup_pend(), 1 << pin)
        && update(kernel, window, bank.wakeup_mask(), |value| {
            value & !(1 << pin)
        })
}

fn level(kernel: &mut Kernel, window: &CapabilityHandle, key: &Key) -> Option<bool> {
    read(kernel, window, key.bank.dat()).map(|data| is_pressed(data, key.pin))
}

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let source = require(&mut kernel, CAPABILITY_INPUT_DRIVER);

    let mut interrupts = [CapabilityHandle::empty(); KEY_COUNT];
    for (slot, interrupt) in interrupts.iter_mut().enumerate() {
        let authority = require(&mut kernel, CAPABILITY_DT_IRQ_FIRST + slot as u32);
        if kernel
            .device_tree_interrupt_open(&authority, interrupt)
            .status
            != 0
        {
            fail(
                &mut kernel,
                console,
                b"eintd: a key interrupt was refused\n",
            );
        }
    }

    let mut pressed = [false; KEY_COUNT];
    for (slot, key) in KEYS.iter().enumerate() {
        if !arm(&mut kernel, &window, key) {
            fail(
                &mut kernel,
                console,
                b"eintd: a key pin could not be armed\n",
            );
        }
        match level(&mut kernel, &window, key) {
            Some(down) => pressed[slot] = down,
            None => fail(
                &mut kernel,
                console,
                b"eintd: a key pin could not be read\n",
            ),
        }
    }

    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        fail(&mut kernel, console, b"eintd: no wait object\n");
    }
    for (slot, interrupt) in interrupts.iter().enumerate() {
        let registration = WaitRegistration {
            wait,
            subject: *interrupt,
            key: slot as u64,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_INTERRUPT,
        };
        if kernel.wait_register(&registration).status != 0 {
            fail(
                &mut kernel,
                console,
                b"eintd: a key interrupt could not be waited on\n",
            );
        }
    }
    write(&mut kernel, console, &[Part::Text(b"eintd: keys armed\n")]);

    loop {
        let mut events = [WaitEvent::empty(); KEY_COUNT];
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            fail(&mut kernel, console, b"eintd: wait failed\n");
        }
        for event in events {
            if event.status != WAIT_STATUS_READY {
                continue;
            }
            let slot = event.key as usize;
            let Some(key) = KEYS.get(slot) else {
                continue;
            };
            if !write_register(&mut kernel, &window, key.bank.wakeup_pend(), 1 << key.pin) {
                fail(
                    &mut kernel,
                    console,
                    b"eintd: a key pending bit could not be cleared\n",
                );
            }
            let Some(down) = level(&mut kernel, &window, key) else {
                fail(
                    &mut kernel,
                    console,
                    b"eintd: a key pin could not be read\n",
                );
            };
            if report(&mut pressed[slot], down) {
                submit(&mut kernel, console, &source, key, down);
            }
            if kernel.interrupt_acknowledge(&interrupts[slot]).status != 0 {
                fail(
                    &mut kernel,
                    console,
                    b"eintd: a key interrupt could not be acknowledged\n",
                );
            }
        }
    }
}

fn submit(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    source: &CapabilityHandle,
    key: &Key,
    down: bool,
) {
    let record = SourceRecord::Key {
        device: INPUT_DEVICE_SOURCE_FIRST,
        page: key.page,
        usage: key.usage,
        down,
    };
    let Ok(bytes) = record.to_bytes() else {
        write(
            kernel,
            console,
            &[Part::Text(b"eintd: key record refused\n")],
        );
        return;
    };
    let status = kernel.input_source_submit(source, &bytes).status;
    let edge: &[u8] = if down { b" down\n" } else { b" up\n" };
    write(
        kernel,
        console,
        &[
            Part::Text(b"eintd: key "),
            Part::Text(key.name.as_bytes()),
            Part::Text(edge),
            Part::Text(b"eintd: submit errno="),
            Part::Number(status as u32),
            Part::Text(b"\n"),
        ],
    );
}

artery_program::entry!(main);
