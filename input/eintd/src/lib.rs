#![cfg_attr(not(test), no_std)]

pub mod keys;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::keys::{KEY_COUNT, KEYS, Key, report};
use artery_abi::capability::CAPABILITY_INPUT_DRIVER;
use artery_abi::capability::{CAPABILITY_DT_IRQ_FIRST, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::SourceRecord;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent,
    WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, granted, kernel, require};
use controlport::channel::send_service;
use eint::bank::{self, Level, Readback, Registers, TRIGGER_BOTH_EDGES};

/// How long the key loop waits for an interrupt before it samples each key's data bit.
const SAMPLE_INTERVAL_MS: i64 = 2000;

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8]) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    let body = message.strip_prefix(b"eintd: ").unwrap_or(message);
    let body = body.strip_suffix(b"\n").unwrap_or(body);
    let _ = kernel.input_driver_reason(body);
    exit(kernel, 1)
}

struct Window<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl Registers for Window<'_> {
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

fn hex(value: u32) -> [Part<'static>; 2] {
    [Part::Hex4((value >> 16) as u16), Part::Hex4(value as u16)]
}

fn report_pin(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    key: &Key,
    when: &[u8],
) -> Option<Readback> {
    let mut registers = Window {
        kernel: &mut *kernel,
        window,
    };
    let Some(state) = bank::readback(&mut registers, key.bank) else {
        write(
            kernel,
            console,
            &[
                Part::Text(b"eintd: "),
                Part::Text(when),
                Part::Text(b" "),
                Part::Text(key.name.as_bytes()),
                Part::Text(b" registers could not be read\n"),
            ],
        );
        return None;
    };
    let [con_hi, con_lo] = hex(state.con);
    let [wcon_hi, wcon_lo] = hex(state.wakeup_con);
    let [mask_hi, mask_lo] = hex(state.mask);
    let [pend_hi, pend_lo] = hex(state.pend);
    let [dat_hi, dat_lo] = hex(state.data);
    let [flt0_hi, flt0_lo] = hex(state.filter[0]);
    let [flt1_hi, flt1_lo] = hex(state.filter[1]);
    write(
        kernel,
        console,
        &[
            Part::Text(b"eintd: "),
            Part::Text(when),
            Part::Text(b" "),
            Part::Text(key.name.as_bytes()),
            Part::Text(b" pin "),
            Part::Number(u32::from(key.pin)),
            Part::Text(b" con="),
            con_hi,
            con_lo,
            Part::Text(b" wkcon="),
            wcon_hi,
            wcon_lo,
            Part::Text(b" mask="),
            mask_hi,
            mask_lo,
            Part::Text(b" pend="),
            pend_hi,
            pend_lo,
            Part::Text(b" dat="),
            dat_hi,
            dat_lo,
            Part::Text(b" flt="),
            flt0_hi,
            flt0_lo,
            flt1_hi,
            flt1_lo,
            Part::Text(b"\n"),
        ],
    );
    Some(state)
}

pub fn run() -> ! {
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
    let mut levels = [false; KEY_COUNT];
    for (slot, key) in KEYS.iter().enumerate() {
        let mut registers = Window {
            kernel: &mut kernel,
            window: &window,
        };
        let armed = bank::arm(&mut registers, key.bank, key.pin, TRIGGER_BOTH_EDGES);
        let down = bank::level(&mut registers, key.bank, key.pin).map(Level::is_low);
        if !armed {
            fail(
                &mut kernel,
                console,
                b"eintd: a key pin could not be armed\n",
            );
        }
        match down {
            Some(down) => {
                pressed[slot] = down;
                levels[slot] = down;
            }
            None => fail(
                &mut kernel,
                console,
                b"eintd: a key pin could not be read\n",
            ),
        }
        report_pin(&mut kernel, console, &window, key, b"armed");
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
    if let Some(control) = granted(&mut kernel, CAPABILITY_SERVICE_CONTROL) {
        let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    }

    loop {
        let mut events = [WaitEvent::empty(); KEY_COUNT];
        let reply = kernel.wait(&wait, &mut events, SAMPLE_INTERVAL_MS);
        if reply.status != 0 {
            fail(&mut kernel, console, b"eintd: wait failed\n");
        }
        for event in &events[..(reply.result as usize).min(KEY_COUNT)] {
            if event.status != WAIT_STATUS_READY {
                write(
                    &mut kernel,
                    console,
                    &[
                        Part::Text(b"eintd: wait event status "),
                        Part::Number(event.status),
                        Part::Text(b" ignored\n"),
                    ],
                );
                continue;
            }
            let slot = event.key as usize;
            let Some(key) = KEYS.get(slot) else {
                continue;
            };
            let mut registers = Window {
                kernel: &mut kernel,
                window: &window,
            };
            let cleared = bank::clear_pending(&mut registers, key.bank, key.pin);
            let down = bank::level(&mut registers, key.bank, key.pin).map(Level::is_low);
            if !cleared {
                fail(
                    &mut kernel,
                    console,
                    b"eintd: a key pending bit could not be cleared\n",
                );
            }
            let Some(down) = down else {
                fail(
                    &mut kernel,
                    console,
                    b"eintd: a key pin could not be read\n",
                );
            };
            report_pin(&mut kernel, console, &window, key, b"wake");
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
        if reply.result == 0 {
            sample(&mut kernel, console, &window, &mut levels);
        }
    }
}

/// Reads the data bit of every key and logs the keys whose level moved since the last sample, so
/// a pressed key whose interrupt never arrives still shows up in the log.
fn sample(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    window: &CapabilityHandle,
    levels: &mut [bool; KEY_COUNT],
) {
    for (slot, key) in KEYS.iter().enumerate() {
        let mut registers = Window {
            kernel: &mut *kernel,
            window,
        };
        let Some(down) = bank::level(&mut registers, key.bank, key.pin).map(Level::is_low) else {
            continue;
        };
        if down != levels[slot] {
            levels[slot] = down;
            let edge: &[u8] = if down { b"down" } else { b"up" };
            write(
                kernel,
                console,
                &[
                    Part::Text(b"eintd: sampled "),
                    Part::Text(key.name.as_bytes()),
                    Part::Text(b" "),
                    Part::Text(edge),
                    Part::Text(b"\n"),
                ],
            );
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
