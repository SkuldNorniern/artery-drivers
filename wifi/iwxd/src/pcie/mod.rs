pub mod boot;
pub mod command;
pub mod context;
pub mod device;
pub mod dma;
pub mod interrupt;
pub mod model;
pub mod nic;
pub mod plan;
pub mod power;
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
    NoPowerManagement,
    NotD0(u32),
    DecodeOff,
    NotReady,
    ClockStuck,
    BusMaster,
    NoInterrupt,
    Dma(dma::Error),
    Rx(rx::Error),
    Fault,
    UnknownDevice(u32),
    Timeout,
    Clock,
    AliveRefused(u16),
    AliveShape(usize),
    PnvmShape,
    QueueFull,
    TooLarge,
    Mismatch(u16),
    Firmware(firmware::Error),
}

impl Error {
    pub const fn reason(&self) -> &'static [u8] {
        match self {
            Self::NoDevice => b"registers read all ones",
            Self::WrongDevice(_) => b"hardware revision is not AX210",
            Self::NoPowerManagement => b"no power management capability",
            Self::NotD0(_) => b"function is not in d0",
            Self::DecodeOff => b"memory decoding is off",
            Self::NotReady => b"card did not hand over ownership",
            Self::ClockStuck => b"mac clock did not stabilise",
            Self::BusMaster => b"bus mastering was refused",
            Self::NoInterrupt => b"no message interrupt enabled",
            Self::Dma(_) => b"dma memory was refused",
            Self::Rx(_) => b"receive ring held a bad descriptor",
            Self::Fault => b"device raised an error interrupt",
            Self::Timeout => b"no answer from firmware",
            Self::Clock => b"monotonic clock cannot be read",
            Self::UnknownDevice(_) => b"no driver model for this pci device",
            Self::AliveRefused(_) => b"firmware reported failure",
            Self::AliveShape(_) => b"alive notification has an unknown size",
            Self::PnvmShape => b"pnvm image shape is not supported",
            Self::Firmware(_) => b"firmware image invalid",
            Self::QueueFull => b"command queue is full",
            Self::TooLarge => b"command payload is too large",
            Self::Mismatch(_) => b"response matches no command",
        }
    }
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
mod audit_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod command_tests;
