#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;

extern crate alloc;

pub mod firmware;
#[cfg(not(test))]
pub mod hardware;
pub mod pcie;
#[cfg(not(test))]
pub mod service_blob;
pub mod station;

#[cfg(test)]
mod synthetic;

#[cfg(test)]
mod fake;
