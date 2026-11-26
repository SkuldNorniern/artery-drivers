#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;

pub mod firmware;
pub mod pcie;

#[cfg(test)]
mod synthetic;

#[cfg(test)]
mod fake;
