#![cfg_attr(not(test), no_std)]

pub mod bus;
pub mod efuse;
pub mod endpoints;
pub mod queue;
pub mod rate;
pub mod tables;

#[cfg(test)]
mod tests;
