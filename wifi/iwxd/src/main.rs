#![no_main]
#![no_std]

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::pci::CAPABILITY_PCI_FUNCTION;
use artery_panic as _;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _function = require(&mut kernel, CAPABILITY_PCI_FUNCTION);
    write(
        &mut kernel,
        console,
        &[Part::Text(b"iwxd: function claimed\n")],
    );
    exit(&mut kernel, 0)
}
