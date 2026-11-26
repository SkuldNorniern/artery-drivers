#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;

pub mod firmware;
#[cfg(not(test))]
pub mod hardware;
pub mod pcie;
#[cfg(not(test))]
pub mod service_blob;

#[cfg(test)]
mod synthetic;

#[cfg(test)]
mod fake;
