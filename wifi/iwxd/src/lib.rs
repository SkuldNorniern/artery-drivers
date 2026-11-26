#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;

pub mod firmware;

#[cfg(test)]
mod synthetic;
