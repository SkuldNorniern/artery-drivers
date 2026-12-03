use super::pdadc::{self, BOUNDARIES, VALUES};
use super::{CTL_EDGES, CTL_ENTRIES, Eeprom, PIERS, Targets, UNUSED_BIN};
use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub const MAX_POWER: u8 = 63;
const TABLE_OFFSET_HALF_DB: i16 = 10;
const CTL_MODE_MASK: u8 = 0x0F;
const CTL_11B: u8 = 1;
const CTL_11G: u8 = 2;
const CTL_2GHT20: u8 = 5;
const BASE_FREQUENCY: u16 = 2300;
const GAIN_STEPS_MAX: usize = 2;
const GAINS_IN_MASK: u16 = 4;
const OVERLAP_MASK: u32 = 0x0F;
const TX_RATE_1: u32 = 0x9934;
const TX_RATE_2: u32 = 0x9938;
const TX_RATE_MAX: u32 = 0x993C;
const TX_RATE_3: u32 = 0xA234;
const TX_RATE_4: u32 = 0xA238;
const TX_RATE_5: u32 = 0xA38C;
const TX_RATE_6: u32 = 0xA390;
const TPC_GAIN: u32 = 0xA258;
const TPC_GAIN_COUNT: u32 = 0x0000_C000;
const TPC_GAIN_1: u32 = 0x0003_0000;
const TPC_GAIN_2: u32 = 0x000C_0000;
const TPC_GAIN_3: u32 = 0x0030_0000;
const TPC_OVERLAP: u32 = 0xA26C;
const PDADC_TABLE: u32 = 0xA2A0;
const PDADC_WORDS: usize = VALUES / 4;
const REVISION_OVERLAP: u16 = 2;
const EDGE_POWER: u8 = 0x3F;
const EDGE_FLAGS: u8 = 0xC0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    pub cck: [u8; 4],
    pub ofdm: [u8; 4],
    pub ht20: [u8; 8],
}

fn bin_frequency(bin: u8) -> u16 {
    BASE_FREQUENCY + u16::from(bin)
}

fn interpolate(target: u16, low: u16, high: u16, left: u8, right: u8) -> u8 {
    if high == low {
        left
    } else {
        ((i32::from(target - low) * i32::from(right) + i32::from(high - target) * i32::from(left))
            / i32::from(high - low)) as u8
    }
}

fn target<const N: usize>(targets: Targets<'_>, frequency: u16) -> [u8; N] {
    let mut out = [0u8; N];
    let mut matched = None;
    let mut below = None;
    if frequency <= bin_frequency(targets.bin(0)) {
        matched = Some(0);
    } else {
        let mut index = 0;
        while index < PIERS && targets.bin(index) != UNUSED_BIN {
            let at = bin_frequency(targets.bin(index));
            if frequency == at {
                matched = Some(index);
                break;
            }
            if frequency < at && index > 0 && frequency > bin_frequency(targets.bin(index - 1)) {
                below = Some(index - 1);
                break;
            }
            index += 1;
        }
        if matched.is_none() && below.is_none() {
            matched = Some(index - 1);
        }
    }
    if let Some(index) = matched {
        out.copy_from_slice(&targets.powers(index)[..N]);
    } else if let Some(index) = below {
        let low = bin_frequency(targets.bin(index));
        let high = bin_frequency(targets.bin(index + 1));
        for (slot, (left, right)) in out
            .iter_mut()
            .zip(targets.powers(index).iter().zip(targets.powers(index + 1)))
        {
            *slot = interpolate(frequency, low, high, *left, *right);
        }
    }
    out
}

fn edge_limit(edges: &[u8], frequency: u16) -> u8 {
    let mut limit = MAX_POWER;
    for index in 0..CTL_EDGES {
        let bin = edges[2 * index];
        if bin == UNUSED_BIN {
            break;
        }
        let at = bin_frequency(bin);
        if frequency == at {
            limit = edges[2 * index + 1] & EDGE_POWER;
            break;
        }
        if index > 0 && frequency < at {
            let previous = edges[2 * (index - 1) + 1];
            if bin_frequency(edges[2 * (index - 1)]) < frequency && previous & EDGE_FLAGS != 0 {
                limit = previous & EDGE_POWER;
            }
            break;
        }
    }
    limit
}

fn region_limit(eeprom: &Eeprom, mode: u8, frequency: u16) -> u8 {
    let mut limit = MAX_POWER;
    for entry in 0..CTL_ENTRIES {
        let index = eeprom.ctl_index(entry);
        if index == 0 {
            break;
        }
        if index & CTL_MODE_MASK == mode & CTL_MODE_MASK {
            limit = limit.min(edge_limit(
                &eeprom.ctl_edges(entry)[..2 * CTL_EDGES],
                frequency,
            ));
        }
    }
    limit
}

pub fn rates(eeprom: &Eeprom, frequency: u16, limit: u8) -> Rates {
    let scaled = limit
        .saturating_sub(eeprom.modal.antenna_gain)
        .min(MAX_POWER);
    let mut rates = Rates {
        cck: target(eeprom.cck_targets(), frequency),
        ofdm: target(eeprom.ofdm_targets(), frequency),
        ht20: target(eeprom.ht20_targets(), frequency),
    };
    for (mode, powers) in [
        (CTL_11B, &mut rates.cck[..]),
        (CTL_11G, &mut rates.ofdm[..]),
        (CTL_2GHT20, &mut rates.ht20[..]),
    ] {
        let ceiling = region_limit(eeprom, mode, frequency).min(scaled);
        for power in powers {
            *power = (*power).min(ceiling);
        }
    }
    rates
}

fn pack(first: u8, second: u8, third: u8, fourth: u8) -> u32 {
    let lane = |power: u8, shift: u32| {
        let adjusted = (i16::from(power.min(MAX_POWER)) + TABLE_OFFSET_HALF_DB) as u32;
        (adjusted & 0x3F) << shift
    };
    lane(first, 0) | lane(second, 8) | lane(third, 16) | lane(fourth, 24)
}

fn gain_steps(eeprom: &Eeprom) -> ([u8; GAIN_STEPS_MAX], usize) {
    let mask = u16::from(eeprom.modal.gain_mask);
    let mut values = [0u8; GAIN_STEPS_MAX];
    let mut count = 0;
    for step in 1..=GAINS_IN_MASK {
        if (mask >> (GAINS_IN_MASK - step)) & 1 != 0 {
            if count >= GAIN_STEPS_MAX {
                break;
            }
            values[count] = (GAINS_IN_MASK - step) as u8;
            count += 1;
        }
    }
    (values, count)
}

fn calibration<T: Transport>(
    wmi: &mut Wmi<T>,
    eeprom: &Eeprom,
    frequency: u16,
) -> Result<(), Error> {
    let overlap = if eeprom.revision() >= REVISION_OVERLAP {
        u16::from(eeprom.modal.gain_overlap)
    } else {
        (wmi.read(TPC_OVERLAP)? & OVERLAP_MASK) as u16
    };
    let (steps, count) = gain_steps(eeprom);
    if count == 0 {
        return Err(Error::Eeprom);
    }
    wmi.field(TPC_GAIN, TPC_GAIN_COUNT, (count as u32 - 1) & 3)?;
    wmi.field(TPC_GAIN, TPC_GAIN_1, u32::from(steps[0]))?;
    wmi.field(TPC_GAIN, TPC_GAIN_2, u32::from(steps[1]))?;
    wmi.field(TPC_GAIN, TPC_GAIN_3, 0)?;
    if eeprom.tx_mask() & 1 == 0 {
        return Ok(());
    }
    let table = pdadc::build(eeprom, frequency, overlap, count)?;
    let mut boundaries = [0u32; BOUNDARIES];
    for (slot, value) in boundaries.iter_mut().zip(table.boundaries) {
        *slot = u32::from(value) & 0x3F;
    }
    wmi.put(
        TPC_OVERLAP,
        (u32::from(overlap) & OVERLAP_MASK)
            | (boundaries[0] << 4)
            | (boundaries[1] << 10)
            | (boundaries[2] << 16)
            | (boundaries[3] << 22),
    )?;
    wmi.write((0..PDADC_WORDS).map(|word| Write {
        address: PDADC_TABLE + 4 * word as u32,
        value: u32::from_le_bytes([
            table.values[4 * word],
            table.values[4 * word + 1],
            table.values[4 * word + 2],
            table.values[4 * word + 3],
        ]),
    }))
}

pub fn apply<T: Transport>(
    wmi: &mut Wmi<T>,
    eeprom: &Eeprom,
    frequency: u16,
    limit: u8,
) -> Result<(), Error> {
    let rates = rates(eeprom, frequency, limit);
    calibration(wmi, eeprom, frequency)?;
    let ofdm = rates.ofdm;
    let cck = rates.cck;
    let ht = rates.ht20;
    wmi.write([
        Write {
            address: TX_RATE_1,
            value: pack(ofdm[0], ofdm[0], ofdm[0], ofdm[0]),
        },
        Write {
            address: TX_RATE_2,
            value: pack(ofdm[0], ofdm[1], ofdm[2], ofdm[3]),
        },
        Write {
            address: TX_RATE_3,
            value: pack(cck[0], ofdm[0], cck[1], cck[1]),
        },
        Write {
            address: TX_RATE_4,
            value: pack(cck[2], cck[2], cck[3], cck[3]),
        },
        Write {
            address: TX_RATE_5,
            value: pack(ht[0], ht[1], ht[2], ht[3]),
        },
        Write {
            address: TX_RATE_6,
            value: pack(ht[4], ht[5], ht[6], ht[7]),
        },
        Write {
            address: TX_RATE_MAX,
            value: u32::from(MAX_POWER),
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eeprom::BYTES;
    use crate::fixtures::parsed_eeprom;

    fn with_targets(bytes: &mut [u8; BYTES]) {
        for (base, stride) in [(183usize, 5usize), (198, 5), (213, 9)] {
            for (index, (bin, power)) in [(112u8, 30u8), (172, 40), (0xFF, 0)].iter().enumerate() {
                let at = base + index * stride;
                bytes[at] = *bin;
                bytes[at + 1..at + stride].fill(*power);
            }
        }
    }

    #[test]
    fn regulatory_limit_less_antenna_gain_caps_every_rate_and_never_goes_below_zero() {
        let eeprom = parsed_eeprom(|bytes| {
            with_targets(bytes);
            bytes[52 + 8] = 4;
        });
        assert_eq!(rates(&eeprom, 2412, 20).ofdm, [16; 4]);
        assert_eq!(rates(&eeprom, 2412, 2).ofdm, [0; 4]);
    }
}
