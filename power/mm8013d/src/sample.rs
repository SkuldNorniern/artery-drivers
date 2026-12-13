//! One pass over the registers the driver reports. The gauge is read through `Gauge`, so the
//! register each value comes from is decided here and nowhere else.

use crate::decode;

const REG_TEMPERATURE: u8 = 0x06;
const REG_VOLTAGE: u8 = 0x08;
const REG_CURRENT_AVERAGE: u8 = 0x14;
const REG_STATE_OF_CHARGE: u8 = 0x2c;
const REG_UI_STATE_OF_CHARGE: u8 = 0x2e;
const REG_CURRENT_NOW: u8 = 0x72;

/// One word-register read of the gauge.
pub trait Gauge {
    type Error;

    fn read_word(&mut self, register: u8) -> Result<u16, Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    /// The raw state of charge, the register the gauge's presence check reads.
    pub state_of_charge_raw: u16,
    pub capacity_percent: u8,
    pub voltage_raw: u16,
    pub temperature_raw: u16,
    pub current_average: i16,
    pub current_now: i16,
}

pub fn sample<G: Gauge>(gauge: &mut G) -> Result<Sample, G::Error> {
    let state_of_charge_raw = gauge.read_word(REG_STATE_OF_CHARGE)?;
    let ui = gauge.read_word(REG_UI_STATE_OF_CHARGE)?;
    Ok(Sample {
        state_of_charge_raw,
        capacity_percent: decode::capacity_percent(ui),
        voltage_raw: gauge.read_word(REG_VOLTAGE)?,
        temperature_raw: gauge.read_word(REG_TEMPERATURE)?,
        current_average: decode::current_signed(gauge.read_word(REG_CURRENT_AVERAGE)?),
        current_now: decode::current_signed(gauge.read_word(REG_CURRENT_NOW)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Words(HashMap<u8, u16>);

    impl Gauge for Words {
        type Error = u8;

        fn read_word(&mut self, register: u8) -> Result<u16, u8> {
            self.0.get(&register).copied().ok_or(register)
        }
    }

    fn held() -> Words {
        Words(HashMap::from([
            (REG_STATE_OF_CHARGE, 0x0040),
            (REG_UI_STATE_OF_CHARGE, 0x0061),
            (REG_VOLTAGE, 0x0f5a),
            (REG_TEMPERATURE, 0x0b1e),
            (REG_CURRENT_AVERAGE, 0xfff6),
            (REG_CURRENT_NOW, 0x00c8),
        ]))
    }

    #[test]
    fn a_sample_takes_each_value_from_its_own_register() {
        let sample = sample(&mut held()).expect("every register is held");
        assert_eq!(sample.state_of_charge_raw, 0x40);
        assert_eq!(sample.capacity_percent, 99);
        assert_eq!(sample.voltage_raw, 0x0f5a);
        assert_eq!(sample.temperature_raw, 0x0b1e);
        assert_eq!(sample.current_average, -10);
        assert_eq!(sample.current_now, 200);
    }

    #[test]
    fn a_register_the_gauge_refuses_fails_the_whole_sample() {
        let mut words = held();
        words.0.remove(&REG_CURRENT_NOW);
        assert_eq!(sample(&mut words), Err(REG_CURRENT_NOW));
    }
}
