#![cfg_attr(not(test), no_std)]

pub mod device;
pub mod firmware;
pub mod regs;
pub mod rxdesc;
pub mod txdesc;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod rig;
