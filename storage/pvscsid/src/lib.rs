#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use blockport::driver;
use device::Adapter;

pub fn run() -> ! {
    driver::run::<Adapter>()
}
