#![no_std]

pub mod identify;
pub mod link;
pub mod patch;
pub mod transport;
pub mod vendor;

#[cfg(test)]
mod patch_tests;
#[cfg(test)]
mod tests;
