#![no_main]
#![no_std]

use artery_panic as _;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};
use mt6363keysd::keys::{LAYOUT, UNVERIFIED_REASON};

/// Exit status when the key layout is not verified on this board.
const EXIT_UNVERIFIED: i32 = 20;
/// Exit status when the master delivers no key interrupt to report from.
const EXIT_NO_EVENTS: i32 = 21;

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    if LAYOUT.is_none() {
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"mt6363keysd: refusing to start: "),
                Part::Text(UNVERIFIED_REASON.as_bytes()),
                Part::Text(b"\n"),
            ],
        );
        exit(&mut kernel, EXIT_UNVERIFIED);
    }
    write(
        &mut kernel,
        console,
        &[Part::Text(
            b"mt6363keysd: refusing to start: spmid delivers no key interrupt yet\n",
        )],
    );
    exit(&mut kernel, EXIT_NO_EVENTS)
}

artery_program::entry!(main);
