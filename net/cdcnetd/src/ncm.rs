const NTH_SIGNATURE: [u8; 4] = *b"NCMH";
const NDP_SIGNATURE: [u8; 4] = *b"NCM0";
const NTH_BYTES: usize = 12;
const NDP_HEADER_BYTES: usize = 8;
const ENTRY_BYTES: usize = 4;
pub const PARAMETERS_BYTES: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parameters {
    pub in_max: u32,
    pub out_max: u32,
    pub out_divisor: u16,
    pub out_remainder: u16,
    pub out_alignment: u16,
}

pub fn parameters(bytes: &[u8]) -> Option<Parameters> {
    if bytes.len() < PARAMETERS_BYTES {
        return None;
    }
    let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let long =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Some(Parameters {
        in_max: long(4),
        out_max: long(16),
        out_divisor: word(20),
        out_remainder: word(22),
        out_alignment: word(24),
    })
}

fn align_up(value: usize, alignment: usize) -> usize {
    if alignment <= 1 {
        return value;
    }
    value.next_multiple_of(alignment)
}

fn put16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}
pub fn build(out: &mut [u8], sequence: u16, datagram: &[u8], limits: &Parameters) -> Option<usize> {
    let divisor = usize::from(limits.out_divisor).max(1);
    let mut index = align_up(NTH_BYTES, divisor);
    index += usize::from(limits.out_remainder) % divisor;
    let ndp = align_up(
        index + datagram.len(),
        usize::from(limits.out_alignment).max(4),
    );
    let total = ndp + NDP_HEADER_BYTES + 2 * ENTRY_BYTES;
    if total > out.len() || (limits.out_max != 0 && total > limits.out_max as usize) {
        return None;
    }
    let (block, datagram_length) = (
        u16::try_from(total).ok()?,
        u16::try_from(datagram.len()).ok()?,
    );
    out[..total].fill(0);
    out[..4].copy_from_slice(&NTH_SIGNATURE);
    put16(out, 4, NTH_BYTES as u16);
    put16(out, 6, sequence);
    put16(out, 8, block);
    put16(out, 10, u16::try_from(ndp).ok()?);
    out[index..index + datagram.len()].copy_from_slice(datagram);
    out[ndp..ndp + 4].copy_from_slice(&NDP_SIGNATURE);
    put16(out, ndp + 4, (NDP_HEADER_BYTES + 2 * ENTRY_BYTES) as u16);
    put16(out, ndp + 8, u16::try_from(index).ok()?);
    put16(out, ndp + 10, datagram_length);
    Some(total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Short,
    Signature,
    Header,
    Table,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ntb {
    block: usize,
    table: usize,
    entries: usize,
}

impl Ntb {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < NTH_BYTES {
            return Err(Error::Short);
        }
        if bytes[..4] != NTH_SIGNATURE {
            return Err(Error::Signature);
        }
        let word = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        if word(4) != NTH_BYTES {
            return Err(Error::Header);
        }
        let block = match word(8) {
            0 => bytes.len(),
            declared if declared <= bytes.len() => declared,
            _ => return Err(Error::Short),
        };
        let table = word(10);
        if table < NTH_BYTES || table + NDP_HEADER_BYTES > block {
            return Err(Error::Table);
        }
        if bytes[table..table + 4] != NDP_SIGNATURE {
            return Err(Error::Signature);
        }
        let length = word(table + 4).min(block - table);
        if length < NDP_HEADER_BYTES + ENTRY_BYTES {
            return Err(Error::Table);
        }
        let ntb = Self {
            block,
            table,
            entries: (length - NDP_HEADER_BYTES) / ENTRY_BYTES,
        };
        let mut seen = 0;
        while let Some((offset, size)) = ntb.datagram(bytes, seen) {
            if offset + size > block || offset < NTH_BYTES {
                return Err(Error::Table);
            }
            seen += 1;
        }
        Ok(ntb)
    }

    pub fn datagram(&self, bytes: &[u8], index: usize) -> Option<(usize, usize)> {
        if index >= self.entries {
            return None;
        }
        let at = self.table + NDP_HEADER_BYTES + index * ENTRY_BYTES;
        let offset = usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        let size = usize::from(u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]));
        (offset != 0 && size != 0).then_some((offset, size))
    }
}
