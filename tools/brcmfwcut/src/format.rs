//! Converts a raw firmware array into the firmware container: a four-byte tag and version, a
//! big-endian count or length, then big-endian body words.

use crate::Kind;
use std::fmt;

const VERSION: u8 = 1;
const WIDE: u16 = 0x8000;
const OFFSET_MASK: u16 = 0x7fff;
const RECORD: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    UcodeLength,
    RecordLength,
    RegisterTooLarge,
    ValueSize,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UcodeLength => write!(f, "ucode length is not a multiple of four"),
            Self::RecordLength => write!(f, "initvals length is not a multiple of eight"),
            Self::RegisterTooLarge => write!(f, "initvals register offset too large"),
            Self::ValueSize => write!(f, "initvals value size or range not supported"),
        }
    }
}

fn header(tag: u8, value: u32) -> Vec<u8> {
    let mut out = vec![tag, VERSION, 0, 0];
    out.extend(value.to_be_bytes());
    out
}

fn ucode(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    if !bytes.len().is_multiple_of(4) {
        return Err(Error::UcodeLength);
    }
    let length = u32::try_from(bytes.len()).map_err(|_| Error::UcodeLength)?;
    let mut out = header(b'u', length);
    for word in bytes.as_chunks::<4>().0 {
        out.extend(u32::from_le_bytes(*word).to_be_bytes());
    }
    Ok(out)
}

fn initvals(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    if !bytes.len().is_multiple_of(RECORD) {
        return Err(Error::RecordLength);
    }
    let mut body = Vec::new();
    let mut count = 0u32;
    for record in bytes.as_chunks::<RECORD>().0 {
        let register = u16::from_le_bytes([record[0], record[1]]);
        let size = u16::from_le_bytes([record[2], record[3]]);
        let value = u32::from_le_bytes([record[4], record[5], record[6], record[7]]);
        if register & !OFFSET_MASK != 0 {
            return Err(Error::RegisterTooLarge);
        }
        match size {
            4 => {
                body.extend((register | WIDE).to_be_bytes());
                body.extend(value.to_be_bytes());
            }
            2 if value <= 0xffff => {
                body.extend(register.to_be_bytes());
                body.extend((value as u16).to_be_bytes());
            }
            _ => return Err(Error::ValueSize),
        }
        count += 1;
    }
    let mut out = header(b'i', count);
    out.extend(body);
    Ok(out)
}

pub fn convert(kind: Kind, bytes: &[u8]) -> Result<Vec<u8>, Error> {
    match kind {
        Kind::Ucode => ucode(bytes),
        Kind::Initvals => initvals(bytes),
    }
}
