#![cfg_attr(not(test), no_std)]

pub mod bus;
pub mod descriptor;
#[cfg(not(test))]
pub mod interface;
#[cfg(not(test))]
pub mod region;

#[cfg(test)]
mod tests;
