#![cfg_attr(not(test), no_std)]

pub mod bringup;
pub mod phy;
pub mod regs;
pub mod ring;

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use device::Nic;
use nicport::driver;

pub fn run() -> ! {
    driver::run::<Nic>()
}
