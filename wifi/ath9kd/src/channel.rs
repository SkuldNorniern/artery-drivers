use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub const FIRST: u8 = 1;
pub const LAST: u8 = 14;
const JAPAN_CHANNEL: u8 = 14;
const SYNTH_CONTROL: u32 = 0x9874;
const SYNTH_KEEP: u32 = 0xC000_0000;
const CCK_TX_CONTROL: u32 = 0xA204;
const CCK_JAPAN: u32 = 0x10;
const TIMING_3: u32 = 0x9814;
const TIMING_3_MANTISSA: u32 = 0xFFFE_0000;
const TIMING_3_EXPONENT: u32 = 0x0001_E000;
const HALF_GI: u32 = 0x99D0;
const HALF_GI_MANTISSA: u32 = 0x0007_FFF0;
const HALF_GI_EXPONENT: u32 = 0x0000_000F;
const COEFFICIENT_SCALE: u32 = 24;
const CLOCK_SCALED: u32 = 0x6400_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channel(u8);

impl Channel {
    pub const FIRST: u8 = FIRST;

    pub const fn new(number: u8) -> Option<Self> {
        if number >= FIRST && number <= LAST {
            Some(Self(number))
        } else {
            None
        }
    }

    pub const fn number(self) -> u8 {
        self.0
    }

    pub const fn frequency(self) -> u16 {
        if self.0 == JAPAN_CHANNEL {
            2484
        } else {
            2407 + 5 * self.0 as u16
        }
    }
}

pub fn slope(scaled: u32) -> (u32, u32) {
    let mut exponent = 31;
    while exponent > 0 && (scaled >> exponent) & 1 == 0 {
        exponent -= 1;
    }
    let exponent = 14 + COEFFICIENT_SCALE - exponent;
    let mantissa = scaled + (1 << (COEFFICIENT_SCALE - exponent - 1));
    (
        mantissa >> (COEFFICIENT_SCALE - exponent),
        exponent.wrapping_sub(16),
    )
}

pub fn delta_slope<T: Transport>(wmi: &mut Wmi<T>, channel: Channel) -> Result<(), Error> {
    let scaled = CLOCK_SCALED / u32::from(channel.frequency());
    let (mantissa, exponent) = slope(scaled);
    wmi.field(TIMING_3, TIMING_3_MANTISSA, mantissa)?;
    wmi.field(TIMING_3, TIMING_3_EXPONENT, exponent)?;
    let (mantissa, exponent) = slope(9 * scaled / 10);
    wmi.field(HALF_GI, HALF_GI_MANTISSA, mantissa)?;
    wmi.field(HALF_GI, HALF_GI_EXPONENT, exponent)
}

pub fn synthesizer<T: Transport>(wmi: &mut Wmi<T>, channel: Channel) -> Result<(), Error> {
    let frequency = u32::from(channel.frequency());
    let held = wmi.read(SYNTH_CONTROL)? & SYNTH_KEEP;
    let transmit = wmi.read(CCK_TX_CONTROL)?;
    wmi.put(
        CCK_TX_CONTROL,
        if channel.number() == JAPAN_CHANNEL {
            transmit | CCK_JAPAN
        } else {
            transmit & !CCK_JAPAN
        },
    )?;
    let select = frequency * 0x1_0000 / 15;
    wmi.put(SYNTH_CONTROL, held | 1 << 29 | 1 << 28 | select)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_gigahertz_channels_map_to_ieee_802_11_frequencies_and_reject_other_numbers() {
        let frequency = |number| Channel::new(number).expect("channel").frequency();
        assert_eq!(frequency(1), 2412);
        assert_eq!(frequency(6), 2437);
        assert_eq!(frequency(13), 2472);
        assert_eq!(frequency(14), 2484);
        assert!(Channel::new(0).is_none());
        assert!(Channel::new(15).is_none());
    }
}
