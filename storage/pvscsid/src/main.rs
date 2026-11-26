#![no_main]
#![no_std]

use artery_panic as _;

mod device;

use blockport::driver::run;
use device::Adapter;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    run::<Adapter>()
}
