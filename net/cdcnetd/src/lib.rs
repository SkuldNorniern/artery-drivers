#![no_std]

pub mod attach;
pub mod descriptor;
pub mod engine;
pub mod ncm;

#[cfg(test)]
mod fixtures;

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use device::Nic;
use nicport::driver;

pub fn run() -> ! {
    driver::run::<Nic>()
}
