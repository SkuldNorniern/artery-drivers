pub const CHUNK_LIMIT: u32 = 1 << 20;
pub const PAGE: u32 = 4096;
const MAX_CHUNKS: usize = 64;
const ZERO_STEP: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub id: u16,
    pub device: u64,
    pub bytes: u32,
}

pub trait Dma {
    fn allocate(&mut self, bytes: u32) -> Option<Chunk>;
    fn write(&mut self, chunk: u16, offset: u32, data: &[u8]);
    fn read(&mut self, chunk: u16, offset: u32, out: &mut [u8]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Budget,
    Refused,
    Full,
    CrossesBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub chunk: u16,
    pub offset: u32,
    pub bytes: u32,
    pub device: u64,
}

impl Span {
    fn contains(&self, at: u32, length: usize) -> bool {
        u64::from(at) + length as u64 <= u64::from(self.bytes)
    }

    pub fn write(&self, dma: &mut impl Dma, at: u32, data: &[u8]) {
        assert!(
            self.contains(at, data.len()),
            "write past the end of a span"
        );
        dma.write(self.chunk, self.offset + at, data);
    }

    pub fn read(&self, dma: &mut impl Dma, at: u32, out: &mut [u8]) {
        assert!(self.contains(at, out.len()), "read past the end of a span");
        dma.read(self.chunk, self.offset + at, out);
    }

    pub fn zero(&self, dma: &mut impl Dma) {
        let zeros = [0u8; ZERO_STEP];
        let mut at = 0;
        while at < self.bytes {
            let step = (self.bytes - at).min(ZERO_STEP as u32);
            self.write(dma, at, &zeros[..step as usize]);
            at += step;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Cursor {
    chunk: Chunk,
    used: u32,
}

pub struct Arena {
    cursors: [Option<Cursor>; MAX_CHUNKS],
    count: usize,
    budget: u32,
    reserved: u32,
}

impl Arena {
    pub const fn new(budget_bytes: u32) -> Self {
        Self {
            cursors: [None; MAX_CHUNKS],
            count: 0,
            budget: budget_bytes,
            reserved: 0,
        }
    }

    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    pub const fn chunks(&self) -> usize {
        self.count
    }

    pub fn alloc(&mut self, dma: &mut impl Dma, bytes: u32, align: u32) -> Result<Span, Error> {
        if bytes == 0 || bytes > CHUNK_LIMIT {
            return Err(Error::TooLarge);
        }
        let found = self.cursors[..self.count]
            .iter_mut()
            .flatten()
            .find_map(|cursor| carve(cursor, bytes, align));
        let span = match found {
            Some(span) => span,
            None => self.grow(dma, bytes, align)?,
        };
        if span.device >> 32 != (span.device + u64::from(bytes) - 1) >> 32 {
            return Err(Error::CrossesBoundary);
        }
        Ok(span)
    }

    fn grow(&mut self, dma: &mut impl Dma, bytes: u32, align: u32) -> Result<Span, Error> {
        if self.count == MAX_CHUNKS {
            return Err(Error::Full);
        }
        let size = if bytes <= CHUNK_LIMIT / 2 {
            CHUNK_LIMIT
        } else {
            bytes.next_multiple_of(PAGE)
        };
        if self.reserved + size > self.budget {
            return Err(Error::Budget);
        }
        let chunk = dma.allocate(size).ok_or(Error::Refused)?;
        self.reserved += chunk.bytes;
        let mut cursor = Cursor { chunk, used: 0 };
        let span = carve(&mut cursor, bytes, align).ok_or(Error::TooLarge)?;
        self.cursors[self.count] = Some(cursor);
        self.count += 1;
        Ok(span)
    }
}

fn carve(cursor: &mut Cursor, bytes: u32, align: u32) -> Option<Span> {
    let offset = cursor.used.next_multiple_of(align.max(1));
    let end = offset.checked_add(bytes)?;
    if end > cursor.chunk.bytes {
        return None;
    }
    cursor.used = end;
    Some(Span {
        chunk: cursor.chunk.id,
        offset,
        bytes,
        device: cursor.chunk.device + u64::from(offset),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Options};

    #[test]
    fn span_that_would_cross_four_gibibytes_is_not_handed_out() {
        let mut fake = Fake::new(Options {
            first_base: 0xffff_f000,
            ..Options::synthetic()
        });
        let mut arena = Arena::new(16 << 20);
        assert_eq!(
            arena.alloc(&mut fake, 8192, 4096).unwrap_err(),
            Error::CrossesBoundary
        );
    }
}
