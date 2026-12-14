#![cfg_attr(not(test), no_std)]

pub mod clock;
pub mod dt;
pub mod ippc;
pub mod mmio;
pub mod phy;
pub mod refusal;
pub mod xhci;

#[cfg(test)]
mod fake;
