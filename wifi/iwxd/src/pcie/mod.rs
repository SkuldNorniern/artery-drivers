pub mod boot;
pub mod command;
pub mod context;
pub mod device;
pub mod dma;
pub mod interrupt;
pub mod nic;
pub mod plan;
pub mod regs;
pub mod rx;

use crate::firmware;
use device::Device;
use dma::Dma;

pub trait Hardware: Device + Dma {}

impl<T: Device + Dma> Hardware for T {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoDevice,
    WrongDevice(u32),
    NotReady,
    ClockStuck,
    BusMaster,
    NoInterrupt,
    Dma(dma::Error),
    Rx(rx::Error),
    Fault,
    Timeout,
    AliveRefused(u16),
    AliveShape(usize),
    PnvmShape,
    QueueFull,
    TooLarge,
    Mismatch(u16),
    Firmware(firmware::Error),
}

impl From<dma::Error> for Error {
    fn from(error: dma::Error) -> Self {
        Self::Dma(error)
    }
}

impl From<firmware::Error> for Error {
    fn from(error: firmware::Error) -> Self {
        Self::Firmware(error)
    }
}

impl From<rx::Error> for Error {
    fn from(error: rx::Error) -> Self {
        Self::Rx(error)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod command_tests;
