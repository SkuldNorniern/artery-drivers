#![no_main]
#![no_std]

use artery_panic as _;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};
use tnkbdd::{attach, uart};

/// Exit status when the keyboard's hardware facts are not proven on this board.
const EXIT_UNVERIFIED: i32 = 20;

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let blocked = [
        (!uart::REGISTERS_PROVEN, uart::REGISTERS_REASON),
        (!uart::HANDSHAKE_PROVEN, uart::HANDSHAKE_REASON),
        (attach::POLARITY.is_none(), attach::POLARITY_REASON),
    ];
    for (_, reason) in blocked.iter().filter(|(blocked, _)| *blocked) {
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"tnkbdd: refusing to start: "),
                Part::Text(reason.as_bytes()),
                Part::Text(b"\n"),
            ],
        );
    }
    exit(&mut kernel, EXIT_UNVERIFIED)
}

artery_program::entry!(main);
