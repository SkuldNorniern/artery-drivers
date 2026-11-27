#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;
#[cfg(not(test))]
use controlport as _;

pub mod baseband;
pub mod efuse;
pub mod firmware;
pub mod h2c;
pub mod mac;
pub mod phy;
pub mod power;
pub mod probe;
pub mod tables;

#[cfg(test)]
mod baseband_tests;
#[cfg(test)]
mod efuse_tests;
#[cfg(test)]
mod fake;
#[cfg(test)]
mod firmware_tests;
#[cfg(test)]
mod h2c_tests;
#[cfg(test)]
mod mac_tests;
#[cfg(test)]
mod phy_tests;
#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod tests;
