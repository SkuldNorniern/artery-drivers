use crate::regs::{
    DDMA_CHECKSUM_CONTINUE, DDMA_CHECKSUM_ENABLE, DDMA_CHECKSUM_FAILED, DDMA_CHECKSUM_RESET,
    DDMA_CONTROL, DDMA_DESTINATION, DDMA_LENGTH_MASK, DDMA_OWN, DDMA_SOURCE, LSSI_PATH_A,
    TDECTRL_VALID, TDECTRL_VALID_BIT, TRANSMIT_BUFFER,
};
use crate::txdesc::{self, Descriptor};
use rtlusb::bus::Registers;
use rtlusb::rate::CCK_1;
use rtlusb::tables::{self, Channel18, Kind, Tables};
use usbgrant::bus::{Control, Pipe, Pipes};
use usbgrant::descriptor::Endpoint;

pub const CHIP: &[u8] = b"rtl8821cu";
pub const VERSION: &[u8] = b"1";
pub const ROLE_FIRMWARE: &[u8] = b"fw";
pub const ROLE_TABLES: &[u8] = b"tables";
const MAGIC: [u8; 4] = *b"RTLF";
const FORMAT_VERSION: u8 = 1;
const HEADER_BYTES: usize = 8;
const SECTION_HEADER_BYTES: usize = 12;
const SECTIONS_MAX: usize = 4;
pub const CHUNK_BYTES: usize = 2048;
const POLL_TRIES: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Short,
    Magic,
    Version,
    Layout,
    MissingSection(Kind),
    Table(tables::RunError),
    Bus,
    Transmit,
    PageNotValid,
    Busy,
    Checksum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    pub address: u32,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image<'a> {
    pub version: u16,
    bytes: &'a [u8],
    count: usize,
}

fn section_at(bytes: &[u8], at: usize) -> Option<(Section<'_>, usize)> {
    let head = bytes.get(at..at + SECTION_HEADER_BYTES)?;
    let address = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    let length = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
    let start = at + SECTION_HEADER_BYTES;
    let data = bytes.get(start..start.checked_add(length)?)?;
    Some((Section { address, data }, start + length))
}

impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let head = bytes.get(..HEADER_BYTES).ok_or(Error::Short)?;
        if head[..4] != MAGIC {
            return Err(Error::Magic);
        }
        if head[4] != FORMAT_VERSION {
            return Err(Error::Version);
        }
        let count = usize::from(head[5]);
        if count == 0 || count > SECTIONS_MAX {
            return Err(Error::Layout);
        }
        let mut at = HEADER_BYTES;
        for _ in 0..count {
            let (section, next) = section_at(bytes, at).ok_or(Error::Layout)?;
            if section.data.is_empty() || !section.address.is_multiple_of(4) {
                return Err(Error::Layout);
            }
            at = next;
        }
        if at != bytes.len() {
            return Err(Error::Layout);
        }
        Ok(Self {
            version: u16::from_le_bytes([head[6], head[7]]),
            bytes,
            count,
        })
    }

    pub fn sections(&self) -> impl Iterator<Item = Section<'a>> + use<'a> {
        let bytes = self.bytes;
        let mut at = HEADER_BYTES;
        (0..self.count).filter_map(move |_| {
            let (section, next) = section_at(bytes, at)?;
            at = next;
            Some(section)
        })
    }
}

fn apply<B: Control>(
    registers: &mut Registers<B>,
    tables: &Tables<'_>,
    kind: Kind,
) -> Result<(), Error> {
    let section = tables.section(kind).ok_or(Error::MissingSection(kind))?;
    tables::run(registers, &section, &mut Channel18::default(), LSSI_PATH_A).map_err(Error::Table)
}

fn wait_for<B: Control>(
    registers: &mut Registers<B>,
    (address, width): (u16, usize),
    condition: (u32, u32),
    failure: Error,
) -> Result<(), Error> {
    match registers.poll(address, width, condition, POLL_TRIES) {
        Ok(true) => Ok(()),
        Ok(false) => Err(failure),
        Err(_) => Err(Error::Bus),
    }
}

pub fn download<B: Pipes>(
    registers: &mut Registers<B>,
    tables: &Tables<'_>,
    image: &Image<'_>,
    endpoint: Endpoint,
) -> Result<(), Error> {
    let bus = |_| Error::Bus;
    for kind in [
        Kind::FirmwarePrepare,
        Kind::FirmwareChunk,
        Kind::FirmwareStart,
    ] {
        if tables.section(kind).is_none() {
            return Err(Error::MissingSection(kind));
        }
    }
    apply(registers, tables, Kind::FirmwarePrepare)?;
    let mut packet = [0u8; txdesc::BYTES + CHUNK_BYTES + 1];
    for section in image.sections() {
        let last = section.data.len().div_ceil(CHUNK_BYTES) - 1;
        for (index, chunk) in section.data.chunks(CHUNK_BYTES).enumerate() {
            apply(registers, tables, Kind::FirmwareChunk)?;
            let mut head = [0u8; txdesc::BYTES];
            Descriptor {
                length: chunk.len() as u16,
                broadcast: false,
                queue: txdesc::QUEUE_BEACON,
                rate: CCK_1,
                sequence: 0,
            }
            .encode(&mut head);
            packet[..txdesc::BYTES].copy_from_slice(&head);
            packet[txdesc::BYTES..txdesc::BYTES + chunk.len()].copy_from_slice(chunk);
            let length = txdesc::BYTES + chunk.len();
            let length = if length.is_multiple_of(usize::from(endpoint.max_packet.max(1))) {
                packet[length] = 0;
                length + 1
            } else {
                length
            };
            registers
                .bus
                .send(Pipe::bulk(endpoint.address), &packet[..length])
                .map_err(|_| Error::Transmit)?;
            wait_for(
                registers,
                (TDECTRL_VALID, 1),
                (u32::from(TDECTRL_VALID_BIT), u32::from(TDECTRL_VALID_BIT)),
                Error::PageNotValid,
            )?;
            let mut control =
                DDMA_CHECKSUM_ENABLE | DDMA_OWN | (chunk.len() as u32 & DDMA_LENGTH_MASK);
            control |= if index == 0 {
                DDMA_CHECKSUM_RESET
            } else {
                DDMA_CHECKSUM_CONTINUE
            };
            registers
                .put(DDMA_SOURCE, 4, TRANSMIT_BUFFER + txdesc::BYTES as u32)
                .map_err(bus)?;
            registers
                .put(
                    DDMA_DESTINATION,
                    4,
                    section.address + (index * CHUNK_BYTES) as u32,
                )
                .map_err(bus)?;
            registers.put(DDMA_CONTROL, 4, control).map_err(bus)?;
            wait_for(registers, (DDMA_CONTROL, 4), (DDMA_OWN, 0), Error::Busy)?;
            if index == last
                && registers.get(DDMA_CONTROL, 4).map_err(bus)? & DDMA_CHECKSUM_FAILED != 0
            {
                return Err(Error::Checksum);
            }
        }
    }
    apply(registers, tables, Kind::FirmwareStart)
}
