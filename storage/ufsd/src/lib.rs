#![cfg_attr(not(test), no_std)]

pub mod ufshci;

#[cfg(target_os = "artery")]
use artery_panic as _;

mod device;

use blockport::driver;
use device::Block;

pub fn run() -> ! {
    driver::run::<Block>()
}
