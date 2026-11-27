#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
extern crate alloc;

pub mod air;
#[cfg(not(test))]
pub mod blob;
pub mod cipher;
pub mod link;
#[cfg(not(test))]
pub mod ports;
pub mod session;

#[cfg(test)]
mod tests;
