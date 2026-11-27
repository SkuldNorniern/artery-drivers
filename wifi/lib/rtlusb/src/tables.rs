use crate::bus::Registers;
use usbgrant::bus::Control;

const MAGIC: [u8; 4] = *b"RTLT";
const FORMAT_VERSION: u8 = 1;
const HEADER_BYTES: usize = 8;
const SECTION_HEADER_BYTES: usize = 4;
const ENTRY_BYTES: usize = 12;
pub const RF_CHANNEL: u8 = 0x18;
const RF_ADDRESS_SHIFT: u32 = 20;
const RF_VALUE_MASK: u32 = 0x000F_FFFF;
const POLL_TRIES: u32 = 1000;
const RADIO_SETTLE_US: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Enable,
    Mac,
    Baseband,
    Agc,
    Radio,
    Disable,
    Band2g,
    Band5g,
    FirmwarePrepare,
    FirmwareChunk,
    FirmwareStart,
}

impl Kind {
    const fn from_tag(tag: u8) -> Option<Self> {
        Some(match tag {
            1 => Self::Enable,
            2 => Self::Mac,
            3 => Self::Baseband,
            4 => Self::Agc,
            5 => Self::Radio,
            6 => Self::Disable,
            7 => Self::Band2g,
            8 => Self::Band5g,
            9 => Self::FirmwarePrepare,
            10 => Self::FirmwareChunk,
            11 => Self::FirmwareStart,
            _ => return None,
        })
    }

    pub const fn tag(self) -> u8 {
        match self {
            Self::Enable => 1,
            Self::Mac => 2,
            Self::Baseband => 3,
            Self::Agc => 4,
            Self::Radio => 5,
            Self::Disable => 6,
            Self::Band2g => 7,
            Self::Band5g => 8,
            Self::FirmwarePrepare => 9,
            Self::FirmwareChunk => 10,
            Self::FirmwareStart => 11,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Short,
    Magic,
    Version,
    Section,
    Entry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Write {
        address: u16,
        width: usize,
        value: u32,
    },
    Update {
        address: u16,
        width: usize,
        clear: u32,
        set: u32,
    },
    Poll {
        address: u16,
        width: usize,
        mask: u32,
        expected: u32,
    },
    Delay {
        microseconds: u32,
    },
    Radio {
        register: u8,
        value: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    pub kind: Kind,
    entries: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tables<'a> {
    bytes: &'a [u8],
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn decode(entry: &[u8]) -> Option<Step> {
    let address = u16::from_le_bytes([entry[2], entry[3]]);
    let width = usize::from(entry[1]);
    let (first, second) = (word(entry, 4), word(entry, 8));
    let sized = matches!(width, 1 | 2 | 4);
    Some(match entry[0] {
        1 if sized => Step::Write {
            address,
            width,
            value: first,
        },
        2 if sized => Step::Update {
            address,
            width,
            clear: first,
            set: second,
        },
        3 if sized => Step::Poll {
            address,
            width,
            mask: first,
            expected: second,
        },
        4 => Step::Delay {
            microseconds: first,
        },
        5 if address <= 0xFF && first <= RF_VALUE_MASK => Step::Radio {
            register: address as u8,
            value: first,
        },
        _ => return None,
    })
}

impl<'a> Tables<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let head = bytes.get(..HEADER_BYTES).ok_or(Error::Short)?;
        if head[..4] != MAGIC {
            return Err(Error::Magic);
        }
        if head[4] != FORMAT_VERSION {
            return Err(Error::Version);
        }
        let tables = Self { bytes };
        let mut seen = 0usize;
        let mut at = HEADER_BYTES;
        for _ in 0..head[5] {
            let section = tables.section_at(at)?;
            if seen & 1 << section.kind.tag() != 0 {
                return Err(Error::Section);
            }
            seen |= 1 << section.kind.tag();
            if section.steps().any(|step| step.is_none()) {
                return Err(Error::Entry);
            }
            at += SECTION_HEADER_BYTES + section.entries.len();
        }
        if at != bytes.len() {
            return Err(Error::Section);
        }
        Ok(tables)
    }

    fn section_at(&self, at: usize) -> Result<Section<'a>, Error> {
        let head = self
            .bytes
            .get(at..at + SECTION_HEADER_BYTES)
            .ok_or(Error::Section)?;
        let kind = Kind::from_tag(head[0]).ok_or(Error::Section)?;
        let count = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let start = at + SECTION_HEADER_BYTES;
        let entries = self
            .bytes
            .get(start..start + count * ENTRY_BYTES)
            .ok_or(Error::Section)?;
        Ok(Section { kind, entries })
    }

    pub fn section(&self, kind: Kind) -> Option<Section<'a>> {
        let mut at = HEADER_BYTES;
        for _ in 0..self.bytes[5] {
            let section = self.section_at(at).ok()?;
            if section.kind == kind {
                return Some(section);
            }
            at += SECTION_HEADER_BYTES + section.entries.len();
        }
        None
    }
}

impl Section<'_> {
    pub fn steps(&self) -> impl Iterator<Item = Option<Step>> + '_ {
        self.entries
            .as_chunks::<ENTRY_BYTES>()
            .0
            .iter()
            .map(|entry| decode(entry))
    }
}

pub fn radio_word(register: u8, value: u32) -> u32 {
    u32::from(register) << RF_ADDRESS_SHIFT | value & RF_VALUE_MASK
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunError {
    Bus,
    Timeout { address: u16 },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Channel18 {
    pub value: Option<u32>,
}

pub fn run<B: Control>(
    registers: &mut Registers<B>,
    section: &Section<'_>,
    channel: &mut Channel18,
    lssi: u16,
) -> Result<(), RunError> {
    for step in section.steps().flatten() {
        match step {
            Step::Write {
                address,
                width,
                value,
            } => registers.put(address, width, value),
            Step::Update {
                address,
                width,
                clear,
                set,
            } => registers.update(address, width, clear, set),
            Step::Poll {
                address,
                width,
                mask,
                expected,
            } => match registers.poll(address, width, (mask, expected), POLL_TRIES) {
                Ok(true) => Ok(()),
                Ok(false) => return Err(RunError::Timeout { address }),
                Err(fault) => Err(fault),
            },
            Step::Delay { microseconds } => {
                registers.bus.pause(microseconds);
                Ok(())
            }
            Step::Radio { register, value } => {
                if register == RF_CHANNEL {
                    channel.value = Some(value);
                }
                let written = registers.put(lssi, 4, radio_word(register, value));
                registers.bus.pause(RADIO_SETTLE_US);
                written
            }
        }
        .map_err(|_| RunError::Bus)?;
    }
    Ok(())
}
