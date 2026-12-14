#![no_main]
#![no_std]

use artery_panic as _;

mod device;

use blockport::driver::run;
use device::Block;

fn main() -> ! {
    run::<Block>()
}

artery_program::entry!(main);
