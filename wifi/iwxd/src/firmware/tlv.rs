use super::Error;

pub const HEADER_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tlv<'a> {
    pub kind: u32,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub struct Tlvs<'a> {
    rest: &'a [u8],
}

impl<'a> Tlvs<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub const fn remaining(&self) -> &'a [u8] {
        self.rest
    }
}

pub fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
}

pub fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let word = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([word[0], word[1]]))
}

impl<'a> Iterator for Tlvs<'a> {
    type Item = Result<Tlv<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let (Some(kind), Some(length)) = (le32(self.rest, 0), le32(self.rest, 4)) else {
            self.rest = &[];
            return Some(Err(Error::Truncated));
        };
        let body = &self.rest[HEADER_BYTES..];
        let length = length as usize;
        let Some(data) = body.get(..length) else {
            self.rest = &[];
            return Some(Err(Error::Truncated));
        };
        let padded = length.next_multiple_of(4).min(body.len());
        self.rest = &body[padded..];
        Some(Ok(Tlv { kind, data }))
    }
}
