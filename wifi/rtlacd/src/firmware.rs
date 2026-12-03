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

#[cfg(test)]
mod tests {
    use crate::fake::{Chip, Event};
    use crate::firmware::{CHUNK_BYTES, Error, Image, download};
    use crate::rig::{container, image, payload, standard_image, tables, write};
    use rtlusb::bus::Registers;
    use rtlusb::tables::{Kind, Tables};
    use usbgrant::descriptor::Endpoint;

    const ENDPOINT: Endpoint = Endpoint {
        address: 0x02,
        max_packet: 512,
    };

    fn run(chip: Chip, bytes: &[u8]) -> (Registers<Chip>, Result<(), Error>) {
        let table = tables(true);
        let tables = Tables::parse(&table).unwrap();
        let image = Image::parse(bytes).unwrap();
        let mut registers = Registers::new(chip);
        let result = download(&mut registers, &tables, &image, ENDPOINT);
        (registers, result)
    }

    #[test]
    fn an_image_lists_each_section_with_its_load_address_and_the_image_version() {
        let bytes = standard_image();
        let parsed = Image::parse(&bytes).unwrap();
        assert_eq!(parsed.version, 0x0123);
        let sections: Vec<_> = parsed
            .sections()
            .map(|s| (s.address, s.data.len()))
            .collect();
        assert_eq!(sections, [(0x0020_0000, 5000), (0x0030_0000, 100)]);
    }

    #[test]
    fn a_malformed_image_is_refused_by_magic_version_count_length_and_trailing_bytes() {
        let good = standard_image();
        let mut magic = good.clone();
        magic[0] = b'X';
        assert_eq!(Image::parse(&magic), Err(Error::Magic));
        let mut version = good.clone();
        version[4] = 2;
        assert_eq!(Image::parse(&version), Err(Error::Version));
        assert_eq!(Image::parse(&good[..6]), Err(Error::Short));
        let mut none = good.clone();
        none[5] = 0;
        assert_eq!(Image::parse(&none), Err(Error::Layout));
        let mut many = good.clone();
        many[5] = 5;
        assert_eq!(Image::parse(&many), Err(Error::Layout));
        assert_eq!(Image::parse(&good[..good.len() - 1]), Err(Error::Layout));
        let mut trailing = good.clone();
        trailing.push(0);
        assert_eq!(Image::parse(&trailing), Err(Error::Layout));
        assert_eq!(
            Image::parse(&image(&[(0x0020_0002, payload(8, 0))])),
            Err(Error::Layout)
        );
        assert_eq!(
            Image::parse(&image(&[(0x0020_0000, vec![])])),
            Err(Error::Layout)
        );
    }

    #[test]
    fn every_section_reaches_its_load_address_in_chunks_on_the_out_endpoint() {
        let bytes = standard_image();
        let (registers, result) = run(Chip::new(), &bytes);
        result.unwrap();
        let chip = &registers.bus;
        let mut dmem: Vec<u8> = Vec::new();
        for index in 0..5000usize.div_ceil(CHUNK_BYTES) {
            dmem.extend(&chip.memory[&(0x0020_0000 + (index * CHUNK_BYTES) as u32)]);
        }
        assert_eq!(dmem, payload(5000, 1));
        assert_eq!(chip.memory[&0x0030_0000], payload(100, 9));
        assert_eq!(chip.bulks().len(), 4);
        assert!(chip.bulks().iter().all(|(endpoint, _)| *endpoint == 0x02));
    }

    #[test]
    fn the_prepare_table_runs_before_the_first_packet_and_the_start_table_after_the_last_copy() {
        let bytes = standard_image();
        let (registers, result) = run(Chip::new(), &bytes);
        result.unwrap();
        let events = &registers.bus.events;
        let position =
            |predicate: &dyn Fn(&Event) -> bool| events.iter().position(predicate).unwrap();
        let prepare = position(&|event| {
            matches!(
                event,
                Event::Write {
                    address: 0x0080,
                    ..
                }
            )
        });
        let first_bulk = position(&|event| matches!(event, Event::Bulk { .. }));
        let start = position(&|event| {
            matches!(
                event,
                Event::Write {
                    address: 0x0081,
                    ..
                }
            )
        });
        let last_copy = events
            .iter()
            .rposition(|event| {
                matches!(
                    event,
                    Event::Write {
                        address: 0x1208,
                        ..
                    }
                )
            })
            .unwrap();
        assert!(prepare < first_bulk);
        assert!(last_copy < start);
    }

    #[test]
    fn a_checksum_flagged_by_the_chip_fails_the_download_before_start() {
        let bytes = standard_image();
        let mut chip = Chip::new();
        chip.corrupt_checksum = true;
        let (registers, result) = run(chip, &bytes);
        assert_eq!(result, Err(Error::Checksum));
        assert!(
            !registers
                .bus
                .writes()
                .iter()
                .any(|(address, _)| *address == 0x0081)
        );
    }

    #[test]
    fn a_chunk_the_chip_never_stores_fails_before_any_copy() {
        let bytes = standard_image();
        let mut chip = Chip::new();
        chip.drop_pages = true;
        let (registers, result) = run(chip, &bytes);
        assert_eq!(result, Err(Error::PageNotValid));
        assert!(
            !registers
                .bus
                .writes()
                .iter()
                .any(|(address, _)| *address == 0x1208)
        );
    }

    #[test]
    fn tables_without_firmware_sections_are_refused_before_any_register_write() {
        let table = container(&[(Kind::Enable, vec![write(5, 1, 1)])]);
        let tables = Tables::parse(&table).unwrap();
        let bytes = standard_image();
        let image = Image::parse(&bytes).unwrap();
        let mut registers = Registers::new(Chip::new());
        assert_eq!(
            download(&mut registers, &tables, &image, ENDPOINT),
            Err(Error::MissingSection(Kind::FirmwarePrepare))
        );
        assert!(registers.bus.events.is_empty());
    }
}
