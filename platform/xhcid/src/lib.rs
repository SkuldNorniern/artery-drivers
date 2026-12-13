#![cfg_attr(not(test), no_std)]

pub mod dt;
pub mod ippc;
pub mod mmio;
pub mod refusal;
pub mod xhci;

#[cfg(test)]
mod fake;
