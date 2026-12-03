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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Chip, Event};

    pub fn entry(op: u8, width: u8, address: u16, first: u32, second: u32) -> [u8; 12] {
        let mut bytes = [0u8; 12];
        bytes[0] = op;
        bytes[1] = width;
        bytes[2..4].copy_from_slice(&address.to_le_bytes());
        bytes[4..8].copy_from_slice(&first.to_le_bytes());
        bytes[8..12].copy_from_slice(&second.to_le_bytes());
        bytes
    }

    pub fn write(address: u16, width: u8, value: u32) -> [u8; 12] {
        entry(1, width, address, value, 0)
    }

    pub fn update(address: u16, width: u8, clear: u32, set: u32) -> [u8; 12] {
        entry(2, width, address, clear, set)
    }

    pub fn poll(address: u16, width: u8, mask: u32, expected: u32) -> [u8; 12] {
        entry(3, width, address, mask, expected)
    }

    pub fn delay(microseconds: u32) -> [u8; 12] {
        entry(4, 0, 0, microseconds, 0)
    }

    pub fn radio(register: u8, value: u32) -> [u8; 12] {
        entry(5, 0, u16::from(register), value, 0)
    }

    pub fn container(sections: &[(Kind, Vec<[u8; 12]>)]) -> Vec<u8> {
        let mut bytes = b"RTLT".to_vec();
        bytes.extend([1, sections.len() as u8, 0, 0]);
        for (kind, entries) in sections {
            bytes.extend([kind.tag(), 0]);
            bytes.extend((entries.len() as u16).to_le_bytes());
            for entry in entries {
                bytes.extend(entry);
            }
        }
        bytes
    }

    pub fn full_tables() -> Vec<u8> {
        container(&[
            (
                Kind::Enable,
                vec![write(0x0005, 1, 0x01), poll(0x0005, 1, 0x01, 0x01)],
            ),
            (Kind::Mac, vec![write(0x0420, 1, 0x40), delay(10)]),
            (Kind::Baseband, vec![write(0x0800, 4, 0x8000_0001)]),
            (Kind::Agc, vec![write(0x0C00, 4, 0x7B00_0001)]),
            (Kind::Radio, vec![radio(0x18, 0x0C01), radio(0x00, 0x30000)]),
            (Kind::Disable, vec![write(0x0005, 1, 0x00)]),
        ])
    }

    #[test]
    fn container_decodes_each_entry_to_the_step_its_operation_names() {
        let bytes = full_tables();
        let tables = Tables::parse(&bytes).unwrap();
        let enable = tables.section(Kind::Enable).unwrap();
        let steps: Vec<_> = enable.steps().collect();
        assert_eq!(
            steps[0],
            Some(Step::Write {
                address: 5,
                width: 1,
                value: 1
            })
        );
        assert_eq!(
            steps[1],
            Some(Step::Poll {
                address: 5,
                width: 1,
                mask: 1,
                expected: 1
            })
        );
        assert!(tables.section(Kind::Disable).is_some());
    }

    #[test]
    fn container_with_wrong_magic_version_or_length_is_refused_before_use() {
        let good = full_tables();
        let mut magic = good.clone();
        magic[0] = b'X';
        assert_eq!(Tables::parse(&magic), Err(Error::Magic));
        let mut version = good.clone();
        version[4] = 2;
        assert_eq!(Tables::parse(&version), Err(Error::Version));
        assert_eq!(Tables::parse(&good[..5]), Err(Error::Short));
        assert_eq!(Tables::parse(&good[..good.len() - 1]), Err(Error::Section));
        let mut trailing = good.clone();
        trailing.push(0);
        assert_eq!(Tables::parse(&trailing), Err(Error::Section));
    }

    #[test]
    fn container_listing_a_section_twice_or_an_unknown_kind_is_refused() {
        let twice = container(&[(Kind::Mac, vec![]), (Kind::Mac, vec![])]);
        assert_eq!(Tables::parse(&twice), Err(Error::Section));
        let mut unknown = container(&[(Kind::Mac, vec![])]);
        unknown[8] = 99;
        assert_eq!(Tables::parse(&unknown), Err(Error::Section));
    }

    #[test]
    fn entry_with_unknown_operation_width_register_or_value_is_refused_at_parse() {
        for bad in [
            entry(9, 1, 0, 0, 0),
            entry(1, 3, 0, 0, 0),
            entry(5, 0, 0x100, 0, 0),
            entry(5, 0, 0x18, 0x10_0000, 0),
        ] {
            assert_eq!(
                Tables::parse(&container(&[(Kind::Mac, vec![bad])])),
                Err(Error::Entry)
            );
        }
    }

    #[test]
    fn section_steps_run_in_order_and_an_update_applies_its_clear_and_set_masks() {
        let bytes = container(&[(
            Kind::Mac,
            vec![
                write(0x0100, 2, 0x06FF),
                update(0x0110, 1, 0x0F, 0x30),
                delay(25),
                write(0x0200, 4, 0xAABB_CCDD),
            ],
        )]);
        let tables = Tables::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.registers[0x0110] = 0xFF;
        let mut registers = Registers::new(chip);
        let mut radio = Channel18::default();
        run(
            &mut registers,
            &tables.section(Kind::Mac).unwrap(),
            &mut radio,
            0x0840,
        )
        .unwrap();
        let events = registers.bus.events.clone();
        assert_eq!(
            events,
            [
                Event::Write {
                    address: 0x0100,
                    bytes: vec![0xFF, 0x06]
                },
                Event::Write {
                    address: 0x0110,
                    bytes: vec![0xF0]
                },
                Event::Pause(25),
                Event::Write {
                    address: 0x0200,
                    bytes: vec![0xDD, 0xCC, 0xBB, 0xAA]
                },
            ]
        );
    }

    #[test]
    fn poll_that_never_matches_reports_a_timeout_naming_its_register() {
        let bytes = container(&[(Kind::Enable, vec![poll(0x0005, 1, 1, 1)])]);
        let tables = Tables::parse(&bytes).unwrap();
        let mut registers = Registers::new(Chip::new());
        let mut radio = Channel18::default();
        assert_eq!(
            run(
                &mut registers,
                &tables.section(Kind::Enable).unwrap(),
                &mut radio,
                0x0840
            ),
            Err(RunError::Timeout { address: 5 })
        );
    }

    #[test]
    fn radio_table_remembers_the_value_written_to_the_channel_register() {
        let bytes = container(&[(Kind::Radio, vec![radio(0x18, 0x0C01), radio(0x00, 0x30000)])]);
        let tables = Tables::parse(&bytes).unwrap();
        let mut registers = Registers::new(Chip::new());
        let mut remembered = Channel18::default();
        run(
            &mut registers,
            &tables.section(Kind::Radio).unwrap(),
            &mut remembered,
            0x0840,
        )
        .unwrap();
        assert_eq!(remembered.value, Some(0x0C01));
        assert_eq!(registers.bus.writes().len(), 2);
    }

    #[test]
    fn bus_failure_inside_a_section_stops_before_any_later_step_writes() {
        let bytes = container(&[(
            Kind::Mac,
            vec![update(0x0100, 1, 1, 0), write(0x0101, 1, 1)],
        )]);
        let tables = Tables::parse(&bytes).unwrap();
        let mut chip = Chip::new();
        chip.fail_reads = true;
        let mut registers = Registers::new(chip);
        let mut radio = Channel18::default();
        assert_eq!(
            run(
                &mut registers,
                &tables.section(Kind::Mac).unwrap(),
                &mut radio,
                0x0840
            ),
            Err(RunError::Bus)
        );
        assert!(registers.bus.writes().is_empty());
    }
}
