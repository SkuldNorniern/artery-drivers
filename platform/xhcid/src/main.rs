#![no_main]
#![no_std]

use artery_panic as _;

use artery_abi::capability::CAPABILITY_DT_REGION_1;
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use xhcid::dt;
use xhcid::ippc::{self, ClockGate};
use xhcid::refusal::Refusal;

/// Exit status of a refused bring-up.
const EXIT_REFUSED: i32 = 30;

fn refuse(kernel: &mut Kernel, console: CapabilityHandle, refusal: Refusal) -> ! {
    write(
        kernel,
        console,
        &[
            Part::Text(b"xhcid: refused: "),
            Part::Text(refusal.reason().as_bytes()),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, EXIT_REFUSED)
}

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let refusal = match ippc::ready(ClockGate::NotProven, dt::DR_MODE, ippc::HOST_POWER_CASE) {
        Err(refusal) => refusal,
        Ok(_) => Refusal::WindowNotGranted,
    };
    refuse(&mut kernel, console, refusal)
}

artery_program::entry!(main);
