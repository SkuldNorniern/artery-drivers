//! Reads one named object out of an ELF64 little-endian relocatable file (`.o` or `.ko`).
//! The symbol must be a defined STT_OBJECT in a PROGBITS section, and its bytes must lie inside
//! that section.

use std::fmt;

const CLASS64: u8 = 2;
const DATA_LE: u8 = 1;
const ET_REL: u16 = 1;
const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHN_LORESERVE: u16 = 0xff00;
const STT_OBJECT: u8 = 1;
const EHDR_SIZE: usize = 64;
const SHDR_SIZE: usize = 64;
const SYM_SIZE: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotElf,
    Truncated,
    NotRelocatable,
    SymtabCount(usize),
    Missing,
    Duplicate,
    NotObject,
    Undefined,
    NotProgbits,
    OutOfSection,
    Empty,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotElf => write!(f, "not an ELF file"),
            Self::Truncated => write!(f, "ELF headers point outside the file"),
            Self::NotRelocatable => write!(f, "not an ELF64 little-endian relocatable object"),
            Self::SymtabCount(count) => write!(f, "expected one symbol table, found {count}"),
            Self::Missing => write!(f, "symbol not found"),
            Self::Duplicate => write!(f, "symbol defined more than once"),
            Self::NotObject => write!(f, "symbol is not an object"),
            Self::Undefined => write!(f, "symbol is undefined or common"),
            Self::NotProgbits => write!(f, "symbol is not in a section with file contents"),
            Self::OutOfSection => write!(f, "symbol extends past its section"),
            Self::Empty => write!(f, "symbol has no bytes"),
        }
    }
}

fn read<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    read(bytes, at).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    read(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    read(bytes, at).map(u64::from_le_bytes)
}

fn offset(value: u64) -> Result<usize, Error> {
    usize::try_from(value).map_err(|_| Error::Truncated)
}

struct Section {
    kind: u32,
    offset: usize,
    size: usize,
    link: usize,
    entsize: usize,
}

fn section(object: &[u8], table: usize, entsize: usize, index: usize) -> Result<Section, Error> {
    let at = index
        .checked_mul(entsize)
        .and_then(|delta| table.checked_add(delta))
        .ok_or(Error::Truncated)?;
    let truncated = || Error::Truncated;
    Ok(Section {
        kind: u32_at(object, at + 4).ok_or_else(truncated)?,
        offset: offset(u64_at(object, at + 24).ok_or_else(truncated)?)?,
        size: offset(u64_at(object, at + 32).ok_or_else(truncated)?)?,
        link: u32_at(object, at + 40).ok_or_else(truncated)? as usize,
        entsize: offset(u64_at(object, at + 56).ok_or_else(truncated)?)?,
    })
}

fn name_at(strtab: &[u8], at: usize) -> Option<&[u8]> {
    let tail = strtab.get(at..)?;
    let end = tail.iter().position(|&byte| byte == 0)?;
    tail.get(..end)
}

pub fn symbol_bytes<'a>(object: &'a [u8], name: &str) -> Result<&'a [u8], Error> {
    if object.get(..4) != Some(b"\x7fELF") {
        return Err(Error::NotElf);
    }
    if object.len() < EHDR_SIZE {
        return Err(Error::Truncated);
    }
    if object[4] != CLASS64 || object[5] != DATA_LE || u16_at(object, 16) != Some(ET_REL) {
        return Err(Error::NotRelocatable);
    }
    let shoff = offset(u64_at(object, 40).ok_or(Error::Truncated)?)?;
    let shentsize = u16_at(object, 58).ok_or(Error::Truncated)? as usize;
    let shnum = u16_at(object, 60).ok_or(Error::Truncated)? as usize;
    if shentsize != SHDR_SIZE {
        return Err(Error::Truncated);
    }
    let sections: Vec<Section> = (0..shnum)
        .map(|index| section(object, shoff, shentsize, index))
        .collect::<Result<_, _>>()?;

    let symtabs: Vec<&Section> = sections.iter().filter(|s| s.kind == SHT_SYMTAB).collect();
    let [symtab] = symtabs.as_slice() else {
        return Err(Error::SymtabCount(symtabs.len()));
    };
    if symtab.entsize != SYM_SIZE {
        return Err(Error::Truncated);
    }
    let strtab = sections.get(symtab.link).ok_or(Error::Truncated)?;
    let strings = object
        .get(
            strtab.offset
                ..strtab
                    .offset
                    .checked_add(strtab.size)
                    .ok_or(Error::Truncated)?,
        )
        .ok_or(Error::Truncated)?;
    let symbols = object
        .get(
            symtab.offset
                ..symtab
                    .offset
                    .checked_add(symtab.size)
                    .ok_or(Error::Truncated)?,
        )
        .ok_or(Error::Truncated)?;

    let mut found: Option<&[u8]> = None;
    for entry in symbols.as_chunks::<SYM_SIZE>().0 {
        let Some(name_at_index) = u32_at(entry, 0) else {
            return Err(Error::Truncated);
        };
        if name_at(strings, name_at_index as usize) != Some(name.as_bytes()) {
            continue;
        }
        if found.is_some() {
            return Err(Error::Duplicate);
        }
        let info = entry[4];
        let shndx = u16_at(entry, 6).ok_or(Error::Truncated)?;
        let value = offset(u64_at(entry, 8).ok_or(Error::Truncated)?)?;
        let size = offset(u64_at(entry, 16).ok_or(Error::Truncated)?)?;
        if info & 0xf != STT_OBJECT {
            return Err(Error::NotObject);
        }
        if shndx == 0 || shndx >= SHN_LORESERVE {
            return Err(Error::Undefined);
        }
        let host = sections.get(shndx as usize).ok_or(Error::Truncated)?;
        if host.kind != SHT_PROGBITS {
            return Err(Error::NotProgbits);
        }
        if size == 0 {
            return Err(Error::Empty);
        }
        let end = value.checked_add(size).ok_or(Error::OutOfSection)?;
        if end > host.size {
            return Err(Error::OutOfSection);
        }
        let start = host.offset.checked_add(value).ok_or(Error::OutOfSection)?;
        let end = start.checked_add(size).ok_or(Error::OutOfSection)?;
        let bytes = object.get(start..end).ok_or(Error::Truncated)?;
        found = Some(bytes);
    }
    found.ok_or(Error::Missing)
}

#[cfg(test)]
pub(crate) fn synthetic_object(rodata: &[u8], symbols: &[(&str, u16, u64, u64)]) -> Vec<u8> {
    let mut strtab = vec![0u8];
    let mut name_offsets = Vec::new();
    for (name, ..) in symbols {
        name_offsets.push(strtab.len() as u32);
        strtab.extend(name.as_bytes());
        strtab.push(0);
    }
    let mut symtab = vec![0u8; SYM_SIZE];
    for (index, (_, shndx, value, size)) in symbols.iter().enumerate() {
        symtab.extend(name_offsets[index].to_le_bytes());
        symtab.push(0x11);
        symtab.push(0);
        symtab.extend(shndx.to_le_bytes());
        symtab.extend(value.to_le_bytes());
        symtab.extend(size.to_le_bytes());
    }
    let mut out = vec![0u8; EHDR_SIZE];
    let rodata_at = out.len();
    out.extend(rodata);
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
    let symtab_at = out.len();
    out.extend(&symtab);
    let strtab_at = out.len();
    out.extend(&strtab);
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
    let shoff = out.len();
    // (type, offset, size, link, entsize)
    let headers: [(u32, usize, usize, u32, usize); 4] = [
        (0, 0, 0, 0, 0),
        (SHT_PROGBITS, rodata_at, rodata.len(), 0, 0),
        (SHT_SYMTAB, symtab_at, symtab.len(), 3, SYM_SIZE),
        (3, strtab_at, strtab.len(), 0, 0),
    ];
    for (kind, at, size, link, entsize) in headers {
        out.extend(0u32.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((at as u64).to_le_bytes());
        out.extend((size as u64).to_le_bytes());
        out.extend(link.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(1u64.to_le_bytes());
        out.extend((entsize as u64).to_le_bytes());
    }
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = CLASS64;
    out[5] = DATA_LE;
    out[6] = 1;
    out[16..18].copy_from_slice(&ET_REL.to_le_bytes());
    out[18..20].copy_from_slice(&62u16.to_le_bytes());
    out[20..24].copy_from_slice(&1u32.to_le_bytes());
    out[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
    out[52..54].copy_from_slice(&(EHDR_SIZE as u16).to_le_bytes());
    out[58..60].copy_from_slice(&(SHDR_SIZE as u16).to_le_bytes());
    out[60..62].copy_from_slice(&4u16.to_le_bytes());
    out
}
