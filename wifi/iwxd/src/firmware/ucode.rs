use super::Error;
use super::tlv::{Tlvs, le32};

pub const MAGIC: u32 = 0x0a4c_5749;
pub const HUMAN_BYTES: usize = 64;
pub const HEADER_BYTES: usize = 4 + 4 + HUMAN_BYTES + 4 + 4 + 8;
pub const IMAGE_ENTRIES: usize = 64;
pub const MAX_SECTIONS: usize = 3 * IMAGE_ENTRIES + 2;
pub const CPU_SEPARATOR: u32 = 0xFFFF_CCCC;
pub const PAGING_SEPARATOR: u32 = 0xAAAA_BBBB;

pub const CAPA_FRAGMENTED_PNVM_IMG: u32 = 32;
pub const CAPA_TLC_OFFLOAD: u32 = 43;
pub const API_NEW_VERSION: u32 = 20;
pub const FLAG_MFP: u32 = 1 << 2;

const API_WORDS: usize = 4;
const CAPA_WORDS: usize = 8;

const KIND_FLAGS: u32 = 18;
const KIND_SEC_RT: u32 = 19;
const KIND_PHY_SKU: u32 = 23;
const KIND_SECURE_SEC_RT: u32 = 24;
const KIND_NUM_OF_CPU: u32 = 27;
const KIND_API_CHANGES_SET: u32 = 29;
const KIND_ENABLED_CAPABILITIES: u32 = 30;
const KIND_N_SCAN_CHANNELS: u32 = 31;
const KIND_PAGING: u32 = 32;
const KIND_FW_VERSION: u32 = 36;
const KIND_CMD_VERSIONS: u32 = 48;
const KIND_IML: u32 = 52;
const KIND_FW_NUM_STATIONS: u32 = 0x100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    pub offset: u32,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub local: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image<'s, 'a> {
    pub lmac: &'s [Section<'a>],
    pub umac: &'s [Section<'a>],
    pub paging: &'s [Section<'a>],
}

#[derive(Debug, Clone)]
pub struct Ucode<'a> {
    pub human: &'a [u8],
    pub version: u32,
    pub build: u32,
    pub flags: u32,
    pub firmware_version: Option<Version>,
    pub cpus: u8,
    pub phy_sku: Option<u32>,
    pub paging_bytes: Option<u32>,
    pub scan_channels: Option<u32>,
    pub stations: Option<u32>,
    pub loader: &'a [u8],
    cmd_versions: &'a [u8],
    api: [u32; API_WORDS],
    capa: [u32; CAPA_WORDS],
    sections: [Section<'a>; MAX_SECTIONS],
    section_count: usize,
}

fn sized(kind: u32, data: &[u8], expected: usize) -> Result<(), Error> {
    if data.len() == expected {
        Ok(())
    } else {
        Err(Error::BadLength(kind))
    }
}

fn split<'s, 'a>(
    sections: &'s [Section<'a>],
    marker: u32,
) -> (&'s [Section<'a>], &'s [Section<'a>]) {
    match sections.iter().position(|section| section.offset == marker) {
        Some(at) => (&sections[..at], &sections[at + 1..]),
        None => (sections, &[]),
    }
}

fn set_words(words: &mut [u32], index: u32, value: u32) {
    if let Some(word) = words.get_mut(index as usize) {
        *word |= value;
    }
}

impl<'a> Ucode<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_BYTES {
            return Err(Error::Truncated);
        }
        if le32(bytes, 0) != Some(0) || le32(bytes, 4) != Some(MAGIC) {
            return Err(Error::BadMagic);
        }
        let human = &bytes[8..8 + HUMAN_BYTES];
        let human = human.split(|byte| *byte == 0).next().unwrap_or(human);
        let mut ucode = Self {
            human,
            version: le32(bytes, 8 + HUMAN_BYTES).ok_or(Error::Truncated)?,
            build: le32(bytes, 12 + HUMAN_BYTES).ok_or(Error::Truncated)?,
            flags: 0,
            firmware_version: None,
            cpus: 1,
            phy_sku: None,
            paging_bytes: None,
            scan_channels: None,
            stations: None,
            loader: &[],
            cmd_versions: &[],
            api: [0; API_WORDS],
            capa: [0; CAPA_WORDS],
            sections: [Section {
                offset: 0,
                data: &[],
            }; MAX_SECTIONS],
            section_count: 0,
        };
        for tlv in Tlvs::new(&bytes[HEADER_BYTES..]) {
            let tlv = tlv?;
            ucode.apply(tlv.kind, tlv.data)?;
        }
        if ucode.section_count == 0 {
            return Err(Error::NoSections);
        }
        if ucode.loader.is_empty() {
            return Err(Error::NoLoader);
        }
        Ok(ucode)
    }

    fn apply(&mut self, kind: u32, data: &'a [u8]) -> Result<(), Error> {
        let word = |at| le32(data, at).ok_or(Error::BadLength(kind));
        match kind {
            KIND_FLAGS => {
                if data.len() < 4 || !data.len().is_multiple_of(4) {
                    return Err(Error::BadLength(kind));
                }
                self.flags = word(0)?;
            }
            KIND_SEC_RT | KIND_SECURE_SEC_RT => {
                if data.len() < 4 {
                    return Err(Error::BadLength(kind));
                }
                let slot = self
                    .sections
                    .get_mut(self.section_count)
                    .ok_or(Error::TooManySections)?;
                *slot = Section {
                    offset: word(0)?,
                    data: &data[4..],
                };
                self.section_count += 1;
            }
            KIND_PHY_SKU => {
                sized(kind, data, 4)?;
                self.phy_sku = Some(word(0)?);
            }
            KIND_NUM_OF_CPU => {
                sized(kind, data, 4)?;
                self.cpus = match word(0)? {
                    cpus @ 1..=2 => cpus as u8,
                    _ => return Err(Error::BadValue(kind)),
                };
            }
            KIND_API_CHANGES_SET => {
                sized(kind, data, 8)?;
                set_words(&mut self.api, word(0)?, word(4)?);
            }
            KIND_ENABLED_CAPABILITIES => {
                sized(kind, data, 8)?;
                set_words(&mut self.capa, word(0)?, word(4)?);
            }
            KIND_N_SCAN_CHANNELS => {
                sized(kind, data, 4)?;
                self.scan_channels = Some(word(0)?);
            }
            KIND_PAGING => {
                sized(kind, data, 4)?;
                self.paging_bytes = Some(word(0)?);
            }
            KIND_FW_VERSION => {
                sized(kind, data, 12)?;
                self.firmware_version = Some(Version {
                    major: word(0)?,
                    minor: word(4)?,
                    local: word(8)?,
                });
            }
            KIND_CMD_VERSIONS => {
                if !self.cmd_versions.is_empty() {
                    return Err(Error::BadValue(kind));
                }
                self.cmd_versions = &data[..data.len() / 4 * 4];
            }
            KIND_IML => self.loader = data,
            KIND_FW_NUM_STATIONS => {
                sized(kind, data, 4)?;
                self.stations = Some(word(0)?);
            }
            _ => {}
        }
        Ok(())
    }

    pub fn has_api(&self, bit: u32) -> bool {
        self.api
            .get((bit / 32) as usize)
            .is_some_and(|word| word & (1 << (bit % 32)) != 0)
    }

    pub fn has_capa(&self, bit: u32) -> bool {
        self.capa
            .get((bit / 32) as usize)
            .is_some_and(|word| word & (1 << (bit % 32)) != 0)
    }

    pub fn sections(&self) -> &[Section<'a>] {
        &self.sections[..self.section_count]
    }

    pub fn cmd_version(&self, command: u8, group: u8) -> Option<(u8, u8)> {
        self.cmd_versions
            .as_chunks::<4>()
            .0
            .iter()
            .find(|entry| entry[0] == command && entry[1] == group)
            .map(|entry| (entry[2], entry[3]))
    }

    pub fn image(&self) -> Result<Image<'_, 'a>, Error> {
        let all = self.sections();
        let (lmac, rest) = split(all, CPU_SEPARATOR);
        let (umac, paging) = split(rest, PAGING_SEPARATOR);
        if [lmac, umac, paging]
            .iter()
            .any(|group| group.len() > IMAGE_ENTRIES)
        {
            return Err(Error::TooManySections);
        }
        Ok(Image { lmac, umac, paging })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{self, container, section, tlv, word};

    #[test]
    fn capability_index_beyond_the_table_is_absent() {
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        assert!(!ucode.has_capa(10_000));
    }

    #[test]
    fn runtime_sections_are_grouped_by_the_cpu_and_paging_separators() {
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        let image = ucode.image().unwrap();
        assert_eq!(image.lmac.len(), 2);
        assert_eq!(image.lmac[0].data.len(), 300);
        assert_eq!(image.lmac[1].offset, 0x200);
        assert_eq!(image.umac.len(), 1);
        assert_eq!(image.umac[0].data.len(), 4096);
        assert_eq!(image.paging.len(), 1);
        assert_eq!(image.paging[0].data, &[4u8; 64]);
    }

    #[test]
    fn image_without_separators_keeps_every_section_in_lmac() {
        let bytes = container(&[
            section(19, 0x100, &[1; 8]),
            section(19, 0x200, &[2; 8]),
            tlv(52, b"iml"),
        ]);
        let ucode = Ucode::parse(&bytes).unwrap();
        let image = ucode.image().unwrap();
        assert_eq!(image.lmac.len(), 2);
        assert!(image.umac.is_empty() && image.paging.is_empty());
    }

    #[test]
    fn command_version_resolves_by_command_and_group_and_misses_otherwise() {
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        assert_eq!(ucode.cmd_version(0x4, 0x0), Some((3, 1)));
        assert_eq!(ucode.cmd_version(0xfe, 0xc), Some((2, 0)));
        assert_eq!(ucode.cmd_version(0x4, 0xc), None);
    }

    #[test]
    fn unknown_tlv_kinds_are_skipped_not_refused() {
        let mut bytes = synthetic::ucode();
        bytes.extend(tlv(0x0fff_0000, b"later-api"));
        assert!(Ucode::parse(&bytes).is_ok());
    }

    #[test]
    fn bad_magic_word_refuses_the_container() {
        let mut bytes = synthetic::ucode();
        bytes[4] ^= 1;
        assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadMagic);
        let mut legacy = synthetic::ucode();
        legacy[0] = 1;
        assert_eq!(Ucode::parse(&legacy).unwrap_err(), Error::BadMagic);
    }

    #[test]
    fn tlv_running_past_the_end_is_refused_as_truncated() {
        let bytes = synthetic::ucode();
        let cut = &bytes[..bytes.len() - 3];
        assert_eq!(Ucode::parse(cut).unwrap_err(), Error::Truncated);
        assert_eq!(Ucode::parse(&bytes[..40]).unwrap_err(), Error::Truncated);
    }

    #[test]
    fn fixed_size_tlv_of_the_wrong_length_is_refused() {
        let bytes = container(&[section(19, 0, &[0; 4]), tlv(52, b"iml"), tlv(29, &[0; 4])]);
        assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadLength(29));
    }

    #[test]
    fn cpu_count_outside_one_or_two_is_refused() {
        let bytes = container(&[tlv(27, &word(3))]);
        assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadValue(27));
    }

    #[test]
    fn container_without_sections_or_without_loader_is_refused() {
        let none = container(&[tlv(52, b"iml")]);
        assert_eq!(Ucode::parse(&none).unwrap_err(), Error::NoSections);
        let no_loader = container(&[section(19, 0, &[0; 4])]);
        assert_eq!(Ucode::parse(&no_loader).unwrap_err(), Error::NoLoader);
    }

    #[test]
    fn more_sections_than_the_device_table_holds_is_refused() {
        let many: Vec<_> = (0..200).map(|_| section(19, 1, &[0; 4])).collect();
        let bytes = container(&many);
        assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::TooManySections);
        let sixty_five: Vec<_> = (0..65)
            .map(|_| section(19, 1, &[0; 4]))
            .chain([tlv(52, b"iml")])
            .collect();
        let bytes = container(&sixty_five);
        let ucode = Ucode::parse(&bytes).unwrap();
        assert_eq!(ucode.image().unwrap_err(), Error::TooManySections);
    }
}
