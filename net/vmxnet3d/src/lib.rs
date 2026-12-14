#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use device::Nic;
use nicport::driver;

pub fn run() -> ! {
    driver::run::<Nic>()
}
