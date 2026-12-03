use super::{Eeprom, GAIN_STEPS, INTERCEPTS, PIERS, UNUSED_BIN};
use crate::error::Error;

pub const VALUES: usize = 128;
pub const BOUNDARIES: usize = 4;
const RANGE: usize = 64;
const MAX_POWER: u16 = 63;
const DEFAULT_BOUNDARY: u16 = 58;
const BASE_FREQUENCY: u16 = 2300;

pub struct Table {
    pub boundaries: [u16; BOUNDARIES],
    pub values: [u8; VALUES],
}

fn locate(target: u8, list: &[u8]) -> (usize, usize, bool) {
    let last = list.len() - 1;
    if target <= list[0] {
        return (0, 0, true);
    }
    if target >= list[last] {
        return (last, last, true);
    }
    for index in 0..last {
        if list[index] == target {
            return (index, index, true);
        }
        if target < list[index + 1] {
            return (index, index + 1, false);
        }
    }
    (0, 0, false)
}

fn interpolate(target: i32, left: i32, right: i32, low: i32, high: i32) -> i32 {
    if right == left {
        low
    } else {
        ((target - left) * high + (right - target) * low) / (right - left)
    }
}

fn expand(minimum: u8, maximum: u8, power: &[u8], vpd: &[u8], out: &mut [u8; RANGE]) {
    let entries = ((i32::from(maximum) - i32::from(minimum)) / 2 + 1).clamp(0, RANGE as i32);
    let mut current = i32::from(minimum);
    for slot in out.iter_mut().take(entries as usize) {
        let (mut low, mut high, _) = locate(current as u8, power);
        if high < 1 {
            high = 1;
        }
        if low == INTERCEPTS - 1 {
            low = INTERCEPTS - 2;
        }
        let (power_low, power_high) = (i32::from(power[low]), i32::from(power[high]));
        let (vpd_low, vpd_high) = (i32::from(vpd[low]), i32::from(vpd[high]));
        *slot = if power_low == power_high {
            vpd_low
        } else {
            ((current - power_low) * vpd_high + (power_high - current) * vpd_low)
                / (power_high - power_low)
        } as u8;
        current += 2;
    }
}

pub fn build(eeprom: &Eeprom, frequency: u16, overlap: u16, gains: usize) -> Result<Table, Error> {
    let bins = eeprom.pier_bins();
    let available = bins
        .iter()
        .position(|bin| *bin == UNUSED_BIN)
        .unwrap_or(PIERS);
    if available == 0 || gains == 0 || gains > GAIN_STEPS {
        return Err(Error::Eeprom);
    }
    let bin = (frequency - BASE_FREQUENCY) as u8;
    let (left, right, exact) = locate(bin, &bins[..available]);
    let mut minimum = [0u8; GAIN_STEPS];
    let mut maximum = [0u8; GAIN_STEPS];
    let mut table = [[0u8; RANGE]; GAIN_STEPS];
    for gain in 0..gains {
        let near = eeprom.pier(left);
        if exact {
            minimum[gain] = near.power[gain][0];
            maximum[gain] = near.power[gain][INTERCEPTS - 1];
            expand(
                minimum[gain],
                maximum[gain],
                near.power[gain],
                near.vpd[gain],
                &mut table[gain],
            );
            continue;
        }
        let far = eeprom.pier(right);
        minimum[gain] = near.power[gain][0].max(far.power[gain][0]);
        maximum[gain] = near.power[gain][INTERCEPTS - 1].min(far.power[gain][INTERCEPTS - 1]);
        let mut from_left = [0u8; RANGE];
        let mut from_right = [0u8; RANGE];
        expand(
            minimum[gain],
            maximum[gain],
            near.power[gain],
            near.vpd[gain],
            &mut from_left,
        );
        expand(
            minimum[gain],
            maximum[gain],
            far.power[gain],
            far.vpd[gain],
            &mut from_right,
        );
        let entries = ((i32::from(maximum[gain]) - i32::from(minimum[gain])) / 2 + 1)
            .clamp(0, RANGE as i32) as usize;
        for index in 0..entries {
            table[gain][index] = interpolate(
                i32::from(bin),
                i32::from(bins[left]),
                i32::from(bins[right]),
                i32::from(from_left[index]),
                i32::from(from_right[index]),
            ) as u8;
        }
    }
    let mut output = Table {
        boundaries: [DEFAULT_BOUNDARY; BOUNDARIES],
        values: [0; VALUES],
    };
    let overlap = i32::from(overlap);
    let mut written = 0usize;
    for gain in 0..gains {
        let low = i32::from(minimum[gain]) / 2;
        output.boundaries[gain] = if gain == gains - 1 {
            u16::from(maximum[gain] / 2)
        } else {
            (u16::from(maximum[gain]) + u16::from(minimum[gain + 1])) / 4
        }
        .min(MAX_POWER);
        let mut step = if gain == 0 {
            -low
        } else {
            i32::from(output.boundaries[gain - 1]) - low - overlap + 1
        };
        let first = i32::from(table[gain][0]);
        let slope = (i32::from(table[gain][1]) - first).max(1);
        while step < 0 && written < VALUES - 1 {
            output.values[written] = (first + step * slope).max(0) as u8;
            written += 1;
            step += 1;
        }
        let size =
            ((i32::from(maximum[gain]) - i32::from(minimum[gain])) / 2 + 1).clamp(2, RANGE as i32);
        let target = i32::from(output.boundaries[gain]) + overlap - low;
        let limit = target.min(size);
        while step < limit && written < VALUES - 1 {
            output.values[written] = table[gain][step as usize];
            written += 1;
            step += 1;
        }
        let last = i32::from(table[gain][size as usize - 1]);
        let tail = (last - i32::from(table[gain][size as usize - 2])).max(1);
        if target >= limit {
            while step <= target && written < VALUES - 1 {
                output.values[written] = (last + (step - limit + 1) * tail).min(255) as u8;
                written += 1;
                step += 1;
            }
        }
    }
    let fill = written.checked_sub(1).map_or(0, |last| output.values[last]);
    for value in &mut output.values[written..] {
        *value = fill;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::fixtures::parsed_eeprom;

    #[test]
    fn pdadc_table_is_refused_without_calibration_piers() {
        let eeprom = parsed_eeprom(|_| {});
        assert!(matches!(build(&eeprom, 2412, 0, 1), Err(Error::Eeprom)));
    }
}
