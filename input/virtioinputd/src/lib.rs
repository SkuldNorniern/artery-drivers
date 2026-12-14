#![cfg_attr(not(test), no_std)]

pub mod event;

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use crate::event::{Touch, Tracker};
use artery_abi::capability::{CAPABILITY_INPUT_DRIVER, CAPABILITY_PCI_FUNCTION};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::{SourceRecord, TOUCH_AXIS_X, TOUCH_AXIS_Y};
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, granted, kernel, require};
use device::Touchpad;

fn fail(kernel: &mut Kernel, console: CapabilityHandle, reason: &[u8]) -> ! {
    write(
        kernel,
        console,
        &[
            Part::Text(b"virtioinputd: "),
            Part::Text(reason),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, 1)
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let Some(function) = granted(&mut kernel, CAPABILITY_PCI_FUNCTION) else {
        fail(&mut kernel, console, b"no PCI function granted");
    };
    let source = require(&mut kernel, CAPABILITY_INPUT_DRIVER);

    let (mut touchpad, [x, y]) = match Touchpad::open(&mut kernel, &function) {
        Ok(opened) => opened,
        Err(reason) => fail(&mut kernel, console, reason),
    };
    for (axis, (min, max)) in [(TOUCH_AXIS_X, x), (TOUCH_AXIS_Y, y)] {
        let record = SourceRecord::TouchAxis {
            device: INPUT_DEVICE_SOURCE_FIRST,
            axis,
            min: min as u16,
            max: max as u16,
        };
        let Ok(bytes) = record.to_bytes() else {
            fail(&mut kernel, console, b"touch axis record refused");
        };
        if kernel.input_source_submit(&source, &bytes).status != 0 {
            fail(&mut kernel, console, b"touch axis not accepted");
        }
    }

    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"virtioinputd: touchpad x "),
            Part::Number(x.0 as u32),
            Part::Text(b".."),
            Part::Number(x.1 as u32),
            Part::Text(b" y "),
            Part::Number(y.0 as u32),
            Part::Text(b".."),
            Part::Number(y.1 as u32),
            Part::Text(b"\n"),
        ],
    );

    let mut tracker = Tracker::new(x, y);
    loop {
        touchpad.wait(&mut kernel);
        while let Some(event) = touchpad.next_event() {
            tracker.feed(event, &mut |touch| {
                report(&mut kernel, console, &source, touch);
            });
        }
    }
}

fn report(kernel: &mut Kernel, console: CapabilityHandle, source: &CapabilityHandle, touch: Touch) {
    let record = SourceRecord::Touch {
        device: INPUT_DEVICE_SOURCE_FIRST,
        contact: touch.contact,
        x: touch.x,
        y: touch.y,
        touching: touch.touching,
    };
    let Ok(bytes) = record.to_bytes() else {
        fail(kernel, console, b"touch record refused");
    };
    if kernel.input_source_submit(source, &bytes).status != 0 {
        fail(kernel, console, b"touch record not accepted");
    }
}
