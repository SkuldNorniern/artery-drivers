#![cfg_attr(not(test), no_std)]

pub mod dma;
pub mod mcu;
pub mod vendor;

#[cfg(test)]
mod tests;
