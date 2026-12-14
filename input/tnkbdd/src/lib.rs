#![cfg_attr(not(test), no_std)]

//! The pogo keyboard of the TB375FC. `frame` reads the UART framing, `report` turns a key report
//! into key edges, and `attach` decides when the keyboard is on the connector.

pub mod attach;
pub mod frame;
pub mod pins;
pub mod report;
pub mod uart;

#[cfg(target_os = "artery")]
use artery_panic as _;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};

/// Exit status when the keyboard's hardware facts are not proven on this board.
const EXIT_UNVERIFIED: i32 = 20;

pub fn run() -> ! {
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
