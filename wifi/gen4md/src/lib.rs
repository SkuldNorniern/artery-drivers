#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

pub mod conninfra;
pub mod mcu;
pub mod wfdma;

use crate::conninfra::{Fault, Power, Step, power_on};
use artery_abi::capability::{CAPABILITY_DT_IRQ_1, CAPABILITY_DT_REGION_1};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};

const STAYS_DOWN: i32 = 0;

/// The design-note gap that blocks each power step on this unit. A refusal names it.
const fn gap(step: Step) -> &'static str {
    match step {
        Step::Rails => "G-W4",
        Step::Dcxo | Step::TcxoSet => "G-W2",
        Step::PowerDomain | Step::Sip => "D-W4",
        Step::ADieCheck => "G-W7",
    }
}

const fn name(step: Step) -> &'static [u8] {
    match step {
        Step::Rails => b"rails",
        Step::Dcxo => b"dcxo",
        Step::TcxoSet => b"tcxo",
        Step::PowerDomain => b"power-domain",
        Step::Sip => b"sip",
        Step::ADieCheck => b"a-die",
    }
}

/// The power port before any step is proven. Every step is refused with the gap that blocks it.
struct Unproven;

impl Power for Unproven {
    fn apply(&mut self, step: Step) -> Result<(), Fault> {
        Err(Fault::Unproven(gap(step)))
    }

    fn revert(&mut self, _step: Step) {}
}

fn line(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], outcome: &[u8]) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"gen4md: step="),
            Part::Text(step),
            Part::Text(b" outcome="),
            Part::Text(outcome),
            Part::Text(b"\n"),
        ],
    );
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let _wfdma = require(&mut kernel, CAPABILITY_DT_IRQ_1);
    line(&mut kernel, console, b"probe", b"ok");

    if let Err(failed) = power_on(&mut Unproven) {
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"gen4md: step=conninfra outcome=refused at="),
                Part::Text(name(failed.step)),
                Part::Text(b" gap="),
                Part::Text(gap(failed.step).as_bytes()),
                Part::Text(b"\n"),
            ],
        );
    }
    exit(&mut kernel, STAYS_DOWN)
}
