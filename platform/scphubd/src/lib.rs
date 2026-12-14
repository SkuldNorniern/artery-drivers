//! The MT6897 sensor hub SCP (`scp@1c400000`). The accelerometer, gyroscope and ambient light
//! sensors sit behind it: the readback DT has no sensor node on any application-processor I2C or
//! SPI bus. LK loads the `scp` partition and starts the hub with an SMC, so this driver attaches to
//! a running hub and never starts it.
//! The hub speaks over IPI mailboxes whose framing is not proven on this board. The driver refuses
//! at start and sends nothing.
#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};

/// Exit status when the IPI framing is not proven on this board.
pub const EXIT_UNPROVEN: i32 = 24;

/// The facts the hub driver needs before it sends a message. Each is unproven on this board.
pub const UNPROVEN: [&str; 3] = [
    "IPI message layout (header and packet words)",
    "sensor IDs of the accelerometer, gyroscope and ambient light",
    "mailbox IDs of the send-table and recv-table",
];

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    for fact in UNPROVEN {
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"scphubd: refusing to start: "),
                Part::Text(fact.as_bytes()),
                Part::Text(b" not proven on this board\n"),
            ],
        );
    }
    exit(&mut kernel, EXIT_UNPROVEN)
}
