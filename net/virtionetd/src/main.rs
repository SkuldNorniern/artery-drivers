#![no_main]
#![no_std]

use artery_panic as _;

mod device;

use device::Nic;
use nicport::driver::run;

fn main() -> ! {
    run::<Nic>()
}

artery_program::entry!(main);
