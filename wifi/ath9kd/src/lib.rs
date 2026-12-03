#![cfg_attr(not(test), no_std)]

#[cfg(not(test))]
use artery_panic as _;

pub mod bringup;
pub mod calib;
pub mod channel;
pub mod chip;
pub mod driver;
pub mod eeprom;
pub mod error;
pub mod firmware;
pub mod htc;
pub mod ini;
pub mod keys;
pub mod mac;
pub mod radio;
pub mod regs;
pub mod reset;
pub mod rx;
pub mod station;
pub mod stream;
pub mod transport;
pub mod tx;
pub mod wmi;

#[cfg(not(test))]
pub mod hardware;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod tests;
