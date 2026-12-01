//! Cuts the Broadcom bcm4331 firmware arrays out of a broadcom-wl object and writes them as
//! `<chip>-<role>@<version>` packages. A part is written only when its blake3 digest matches the
//! known value in `PARTS`.

pub mod elf;
pub mod format;

use blake3::hash;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ucode,
    Initvals,
}

#[derive(Debug, Clone, Copy)]
pub struct Part {
    pub symbol: &'static str,
    pub kind: Kind,
    pub package: &'static str,
    pub blake3: &'static str,
}

pub const PARTS: [Part; 3] = [
    Part {
        symbol: "ucode29_mimo",
        kind: Kind::Ucode,
        package: "bcm4331-ucode@6.30.163.46",
        blake3: "b2c70139425dd19cdd0d666d98342cf7e50ea23f10367c5e06b3b37d012c901b",
    },
    Part {
        symbol: "ht0initvals29",
        kind: Kind::Initvals,
        package: "bcm4331-initvals@6.30.163.46",
        blake3: "a8eb5f2fb6e336ff1a192e6290d5201d1124d73ac91315472c618a9d027d2c68",
    },
    Part {
        symbol: "ht0bsinitvals29",
        kind: Kind::Initvals,
        package: "bcm4331-bsinit@6.30.163.46",
        blake3: "fa3695f9558aa0df959d8a523ccf1e33a11e40316058d325418a7db9bc590f08",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    pub package: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Elf(elf::Error),
    Format(format::Error),
    Digest(&'static str),
}

impl From<elf::Error> for Error {
    fn from(error: elf::Error) -> Self {
        Self::Elf(error)
    }
}

impl From<format::Error> for Error {
    fn from(error: format::Error) -> Self {
        Self::Format(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Elf(error) => write!(f, "object: {error}"),
            Self::Format(error) => write!(f, "format: {error}"),
            Self::Digest(package) => write!(f, "{package}: blake3 does not match the known digest"),
        }
    }
}

pub fn cut(object: &[u8], parts: &[Part]) -> Result<Vec<Cut>, Error> {
    parts
        .iter()
        .map(|part| {
            let raw = elf::symbol_bytes(object, part.symbol)?;
            let bytes = format::convert(part.kind, raw)?;
            if hash(&bytes).to_hex().as_str() != part.blake3 {
                return Err(Error::Digest(part.package));
            }
            Ok(Cut {
                package: part.package,
                bytes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
