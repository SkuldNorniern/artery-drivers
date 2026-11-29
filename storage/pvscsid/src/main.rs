#![no_main]
#![no_std]

use artery_panic as _;

mod device;

use blockport::driver::run;
use device::Adapter;

fn main() -> ! {
    run::<Adapter>()
}

artery_program::entry!(main);
