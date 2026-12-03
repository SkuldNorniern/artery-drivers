use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;
use core::fmt::{Debug, Formatter, Result as FormatResult};

pub mod board;
pub mod pdadc;
pub mod power;

const WINDOW: u32 = 0x2000;
const WORD_SHIFT: u32 = 2;
const START_WORD: u32 = 64;
const STATUS: u32 = 0x407C;
const STATUS_VALUE: u32 = 0xFFFF;
const STATUS_BUSY: u32 = 0x0001_0000;
const STATUS_PROTECTED: u32 = 0x0004_0000;
const STATUS_TIMEOUT_US: u32 = 100_000;
const MAGIC: u16 = 0xA55A;
const MAGIC_WORD: u32 = 0;
const VERSION_MAJOR: u16 = 0xE;
const MINOR_MINIMUM: u16 = 1;
const READS_PER_BATCH: usize = 8;
pub const BYTES: usize = 376;
pub const TX_MASK_SUPPORTED: u8 = 1;
const HEADER_MAC: usize = 12;
const WORDS: usize = BYTES / 2;
const BIG_ENDIAN: u8 = 0x01;
pub const SPURS: usize = 5;
pub const PIERS: usize = 3;
pub const CTL_ENTRIES: usize = 12;
pub const CTL_EDGES: usize = 4;
pub const GAIN_STEPS: usize = 2;
pub const INTERCEPTS: usize = 5;
pub const UNUSED_BIN: u8 = 0xFF;

const HEADER_LENGTH: usize = 0;
const HEADER_VERSION: usize = 4;
const HEADER_OPERATION: usize = 6;
const HEADER_MISC: usize = 7;
const HEADER_REGULATORY: usize = 8;
const HEADER_RX_MASK: usize = 18;
const HEADER_TX_MASK: usize = 19;
const HEADER_TX_GAIN: usize = 31;
const MODAL: usize = 52;
const PIER_BINS: usize = 120;
const PIER_DATA: usize = 123;
const PIER_BYTES: usize = 20;
const TARGET_CCK: usize = 183;
const TARGET_OFDM: usize = 198;
const TARGET_HT20: usize = 213;
const LEGACY_TARGET_BYTES: usize = 5;
const HT_TARGET_BYTES: usize = 9;
const CTL_INDEX: usize = 267;
const CTL_DATA: usize = 279;
const CTL_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modal {
    pub chain_control: u32,
    pub common_control: u32,
    pub antenna_gain: u8,
    pub switch_settling: u8,
    pub tx_rx_attenuation: u8,
    pub rx_tx_margin: u8,
    pub adc_desired_size: u8,
    pub tx_end_to_xpa_off: u8,
    pub tx_end_to_rx_on: u8,
    pub tx_frame_to_xpa_on: u8,
    pub threshold_62: u8,
    pub gain_mask: u8,
    pub iq_i: u8,
    pub iq_q: u8,
    pub gain_overlap: u8,
    pub output_bias: [u8; 5],
    pub driver_bias_1: [u8; 5],
    pub driver_bias_2: [u8; 5],
    pub tx_frame_to_data_start: u8,
    pub tx_frame_to_pa_on: u8,
    pub ht40_power_increment: u8,
    pub bsw_attenuation: u8,
    pub bsw_margin: u8,
    pub ht40_switch_settling: u8,
    pub xatten2_db: u8,
    pub xatten2_margin: u8,
    pub version: u8,
    pub diversity_control_1: u8,
    pub diversity_control_2: u8,
    pub baseband_scale: u8,
    pub spurs: [u16; SPURS],
}

#[derive(Clone, PartialEq, Eq)]
pub struct Eeprom {
    raw: [u8; BYTES],
    big_endian: bool,
    pub modal: Modal,
}

impl Debug for Eeprom {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> FormatResult {
        formatter.debug_struct("Eeprom").finish_non_exhaustive()
    }
}

fn low(byte: u8) -> u8 {
    byte & 0xF
}

fn high(byte: u8) -> u8 {
    byte >> 4
}

impl Eeprom {
    fn u16_at(&self, offset: usize) -> u16 {
        let bytes = [self.raw[offset], self.raw[offset + 1]];
        if self.big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        }
    }

    pub fn parse(words: &[u16]) -> Result<Self, Error> {
        if words.len() < WORDS {
            return Err(Error::Malformed);
        }
        let mut raw = [0u8; BYTES];
        for (bytes, word) in raw.as_chunks_mut::<2>().0.iter_mut().zip(words) {
            *bytes = word.to_le_bytes();
        }
        let mut shell = Self {
            raw,
            big_endian: false,
            modal: Modal::decode(&raw, false),
        };
        shell.big_endian = shell.raw[HEADER_MISC] & BIG_ENDIAN != 0;
        let length = usize::from(shell.u16_at(HEADER_LENGTH)) / 2;
        let covered = length.min(WORDS);
        let checksum = words[..covered].iter().fold(0u16, |sum, word| sum ^ word);
        if checksum != u16::MAX {
            return Err(Error::Eeprom);
        }
        let version = shell.u16_at(HEADER_VERSION);
        if version >> 12 != VERSION_MAJOR || version & 0x0FFF < MINOR_MINIMUM {
            return Err(Error::Eeprom);
        }
        shell.modal = Modal::decode(&shell.raw, shell.big_endian);
        Ok(shell)
    }

    pub fn revision(&self) -> u16 {
        self.u16_at(HEADER_VERSION) & 0x0FFF
    }

    pub fn operation_flags(&self) -> u8 {
        self.raw[HEADER_OPERATION]
    }

    pub fn regulatory_domain(&self) -> u16 {
        self.u16_at(HEADER_REGULATORY)
    }

    pub fn mac_address(&self) -> [u8; 6] {
        let mut address = [0u8; 6];
        address.copy_from_slice(&self.raw[HEADER_MAC..HEADER_MAC + 6]);
        address
    }

    pub fn rx_mask(&self) -> u8 {
        self.raw[HEADER_RX_MASK]
    }

    pub fn tx_mask(&self) -> u8 {
        self.raw[HEADER_TX_MASK]
    }

    pub fn tx_gain_kind(&self) -> u8 {
        self.raw[HEADER_TX_GAIN]
    }

    pub fn pier_bins(&self) -> &[u8] {
        &self.raw[PIER_BINS..PIER_BINS + PIERS]
    }

    pub fn pier(&self, index: usize) -> Pier<'_> {
        let start = PIER_DATA + index * PIER_BYTES;
        let bytes = &self.raw[start..start + PIER_BYTES];
        Pier {
            power: [&bytes[0..INTERCEPTS], &bytes[INTERCEPTS..2 * INTERCEPTS]],
            vpd: [
                &bytes[2 * INTERCEPTS..3 * INTERCEPTS],
                &bytes[3 * INTERCEPTS..4 * INTERCEPTS],
            ],
        }
    }

    pub fn cck_targets(&self) -> Targets<'_> {
        Targets::new(&self.raw[TARGET_CCK..], LEGACY_TARGET_BYTES)
    }

    pub fn ofdm_targets(&self) -> Targets<'_> {
        Targets::new(&self.raw[TARGET_OFDM..], LEGACY_TARGET_BYTES)
    }

    pub fn ht20_targets(&self) -> Targets<'_> {
        Targets::new(&self.raw[TARGET_HT20..], HT_TARGET_BYTES)
    }

    pub fn ctl_index(&self, entry: usize) -> u8 {
        self.raw[CTL_INDEX + entry]
    }

    pub fn ctl_edges(&self, entry: usize) -> &[u8] {
        let start = CTL_DATA + entry * CTL_BYTES;
        &self.raw[start..start + CTL_BYTES]
    }
}

pub struct Pier<'a> {
    pub power: [&'a [u8]; GAIN_STEPS],
    pub vpd: [&'a [u8]; GAIN_STEPS],
}

#[derive(Clone, Copy)]
pub struct Targets<'a> {
    bytes: &'a [u8],
    stride: usize,
}

impl<'a> Targets<'a> {
    fn new(bytes: &'a [u8], stride: usize) -> Self {
        Self { bytes, stride }
    }

    pub fn bin(&self, index: usize) -> u8 {
        self.bytes[index * self.stride]
    }

    pub fn powers(&self, index: usize) -> &'a [u8] {
        let start = index * self.stride + 1;
        &self.bytes[start..start + self.stride - 1]
    }
}

impl Modal {
    fn decode(raw: &[u8; BYTES], big_endian: bool) -> Self {
        let at = |offset: usize| raw[MODAL + offset];
        let long = |offset: usize| {
            let bytes = [at(offset), at(offset + 1), at(offset + 2), at(offset + 3)];
            if big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        let mut spurs = [0u16; SPURS];
        for (index, spur) in spurs.iter_mut().enumerate() {
            let bytes = [at(48 + 4 * index), at(49 + 4 * index)];
            *spur = if big_endian {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            };
        }
        let version = at(37);
        let (output_bias, driver_bias_1, driver_bias_2) = if version >= 2 {
            (
                [
                    low(at(25)),
                    high(at(25)),
                    low(at(38)),
                    high(at(38)),
                    low(at(39)),
                ],
                [
                    low(at(26)),
                    high(at(26)),
                    low(at(40)),
                    high(at(40)),
                    low(at(41)),
                ],
                [
                    low(at(36)),
                    high(at(36)),
                    low(at(42)),
                    high(at(42)),
                    low(at(43)),
                ],
            )
        } else if version == 1 {
            (
                [
                    low(at(25)),
                    high(at(25)),
                    high(at(25)),
                    high(at(25)),
                    high(at(25)),
                ],
                [
                    low(at(26)),
                    high(at(26)),
                    high(at(26)),
                    high(at(26)),
                    high(at(26)),
                ],
                [
                    low(at(36)),
                    high(at(36)),
                    high(at(36)),
                    high(at(36)),
                    high(at(36)),
                ],
            )
        } else {
            ([low(at(25)); 5], [low(at(26)); 5], [low(at(26)); 5])
        };
        Self {
            chain_control: long(0),
            common_control: long(4),
            antenna_gain: at(8),
            switch_settling: at(9),
            tx_rx_attenuation: at(10),
            rx_tx_margin: at(11),
            adc_desired_size: at(12),
            tx_end_to_xpa_off: at(15),
            tx_end_to_rx_on: at(16),
            tx_frame_to_xpa_on: at(17),
            threshold_62: at(18),
            gain_mask: at(20),
            iq_i: at(22),
            iq_q: at(23),
            gain_overlap: at(24),
            output_bias,
            driver_bias_1,
            driver_bias_2,
            tx_frame_to_data_start: at(28),
            tx_frame_to_pa_on: at(29),
            ht40_power_increment: at(30),
            bsw_attenuation: at(31),
            bsw_margin: at(32),
            ht40_switch_settling: at(33),
            xatten2_db: at(34),
            xatten2_margin: at(35),
            version,
            diversity_control_1: high(at(39)),
            diversity_control_2: high(at(41)),
            baseband_scale: at(46),
            spurs,
        }
    }
}

fn status_value<T: Transport>(wmi: &mut Wmi<T>) -> Result<u16, Error> {
    Ok((wmi.read(STATUS)? & STATUS_VALUE) as u16)
}

fn read_checked_word<T: Transport>(wmi: &mut Wmi<T>, word: u32) -> Result<u16, Error> {
    wmi.read(WINDOW + (word << WORD_SHIFT))?;
    wmi.wait(STATUS, STATUS_BUSY | STATUS_PROTECTED, 0, STATUS_TIMEOUT_US)?;
    status_value(wmi)
}

pub fn read<T: Transport>(wmi: &mut Wmi<T>) -> Result<Eeprom, Error> {
    let magic = read_checked_word(wmi, MAGIC_WORD)?;
    let swapped = if magic == MAGIC {
        false
    } else if magic.swap_bytes() == MAGIC {
        true
    } else {
        return Err(Error::Eeprom);
    };
    let mut words = [0u16; WORDS];
    let mut addresses = [0u32; READS_PER_BATCH];
    let mut values = [0u32; READS_PER_BATCH];
    for (start, chunk) in words.chunks_mut(READS_PER_BATCH).enumerate() {
        let first = START_WORD + (start * READS_PER_BATCH) as u32;
        for (index, address) in addresses[..chunk.len()].iter_mut().enumerate() {
            *address = WINDOW + ((first + index as u32) << WORD_SHIFT);
        }
        wmi.read_many(&addresses[..chunk.len()], &mut values[..chunk.len()])?;
        for (word, value) in chunk.iter_mut().zip(&values) {
            *word = if swapped {
                (*value as u16).swap_bytes()
            } else {
                *value as u16
            };
        }
    }
    Eeprom::parse(&words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;
    use crate::fixtures::{EEPROM_VERSION, connected, eeprom_image, parsed_eeprom, words};

    fn install(device: &Device, bytes: &[u8; BYTES], magic: u16, swap: bool) {
        let mut state = device.state();
        state.registers.insert(WINDOW, u32::from(magic));
        for (index, word) in words(bytes).into_iter().enumerate() {
            let word = if swap { word.swap_bytes() } else { word };
            state
                .registers
                .insert(WINDOW + 4 * (START_WORD + index as u32), u32::from(word));
        }
    }

    #[test]
    fn parsed_image_exposes_the_revision_tx_mask_and_gain_kind_it_was_built_with() {
        let eeprom = parsed_eeprom(|bytes| {
            bytes[19] = 1;
            bytes[31] = 1;
        });
        assert_eq!(eeprom.revision(), 0x0A);
        assert_eq!(eeprom.tx_mask(), 1);
        assert_eq!(eeprom.tx_gain_kind(), 1);
    }

    #[test]
    fn checksum_that_does_not_fold_to_all_ones_is_refused() {
        let mut bytes = eeprom_image(|_| {});
        bytes[100] ^= 1;
        assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
    }

    #[test]
    fn major_version_other_than_the_supported_one_is_refused() {
        let bytes = eeprom_image(|bytes| bytes[4..6].copy_from_slice(&0xD00Au16.to_le_bytes()));
        assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
    }

    #[test]
    fn minor_version_below_the_backward_compatible_one_is_refused() {
        let bytes = eeprom_image(|bytes| bytes[4..6].copy_from_slice(&0xE000u16.to_le_bytes()));
        assert_eq!(Eeprom::parse(&words(&bytes)), Err(Error::Eeprom));
    }

    #[test]
    fn word_list_shorter_than_the_header_is_refused_without_panicking() {
        assert_eq!(Eeprom::parse(&[0; 10]), Err(Error::Malformed));
    }

    #[test]
    fn big_endian_flag_makes_multibyte_fields_read_big_endian() {
        let bytes = eeprom_image(|bytes| {
            bytes[7] = 1;
            bytes[0..2].copy_from_slice(&(BYTES as u16).to_be_bytes());
            bytes[4..6].copy_from_slice(&EEPROM_VERSION.to_be_bytes());
            bytes[8..10].copy_from_slice(&0x1234u16.to_be_bytes());
            bytes[52..56].copy_from_slice(&0x0102_0304u32.to_be_bytes());
        });
        let eeprom = Eeprom::parse(&words(&bytes)).expect("valid image");
        assert_eq!(eeprom.revision(), 0x0A);
        assert_eq!(eeprom.regulatory_domain(), 0x1234);
        assert_eq!(eeprom.modal.chain_control, 0x0102_0304);
    }

    #[test]
    fn eeprom_read_goes_through_the_register_window_and_returns_the_stored_image() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let bytes = eeprom_image(|bytes| bytes[31] = 1);
        install(&device, &bytes, MAGIC, false);
        let eeprom = read(&mut wmi).expect("eeprom");
        assert_eq!(eeprom.tx_gain_kind(), 1);
    }

    #[test]
    fn eeprom_stored_with_byte_swapped_words_is_read_back_in_order() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let bytes = eeprom_image(|bytes| bytes[31] = 1);
        install(&device, &bytes, MAGIC.swap_bytes(), true);
        let eeprom = read(&mut wmi).expect("eeprom");
        assert_eq!(eeprom.tx_gain_kind(), 1);
    }

    #[test]
    fn eeprom_without_the_magic_word_is_refused() {
        let device = Device::new();
        let mut wmi = connected(&device);
        install(&device, &eeprom_image(|_| {}), 0x1234, false);
        assert_eq!(read(&mut wmi).map(|_| ()), Err(Error::Eeprom));
    }

    #[test]
    fn eeprom_read_times_out_instead_of_spinning_on_a_busy_window() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(WINDOW, 0x1_0000);
        assert_eq!(read(&mut wmi).map(|_| ()), Err(Error::Timeout(STATUS)));
    }
}
