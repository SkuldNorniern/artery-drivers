use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub mod iq;
pub mod noise;
pub mod pa;

pub const AGC: u32 = 0x9860;
pub const AGC_CAL: u32 = 0x0000_0001;
pub const AGC_NOISE_FLOOR: u32 = 0x0000_0002;
pub const AGC_ENABLE_NOISE_FLOOR: u32 = 0x0000_8000;
const AGC_FILTER_CAL: u32 = 0x0001_0000;
pub const AGC_NO_UPDATE_NOISE_FLOOR: u32 = 0x0002_0000;
const ADC_CONTROL: u32 = 0x982C;
const ADC_OFF_POWER_DETECT: u32 = 0x0000_8000;
const LEAKAGE_CONTROL: u32 = 0xA358;
const LEAKAGE_ENABLE: u32 = 0x0000_0002;
const POWER_CONTROL_GAIN: u32 = 0xA258;
const POWER_DETECT_CAL: u32 = 0x0040_0000;
const CAL_TIMEOUT_US: u32 = 100_000;
const IQ_INTERVAL_MS: u64 = 1_000;
const LONG_INTERVAL_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calibration {
    iq: iq::Iq,
    pa: pa::Skip,
    next_short: u64,
    next_long: u64,
}

fn carrier_leakage<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.set(LEAKAGE_CONTROL, LEAKAGE_ENABLE)?;
    wmi.clear(ADC_CONTROL, ADC_OFF_POWER_DETECT)?;
    wmi.set(AGC, AGC_FILTER_CAL)?;
    wmi.set(POWER_CONTROL_GAIN, POWER_DETECT_CAL)?;
    wmi.set(AGC, AGC_CAL)?;
    wmi.wait(AGC, AGC_CAL, 0, CAL_TIMEOUT_US)?;
    wmi.set(ADC_CONTROL, ADC_OFF_POWER_DETECT)?;
    wmi.clear(LEAKAGE_CONTROL, LEAKAGE_ENABLE)?;
    wmi.clear(AGC, AGC_FILTER_CAL)
}

impl Calibration {
    pub fn init<T: Transport>(wmi: &mut Wmi<T>, now: u64) -> Result<Self, Error> {
        carrier_leakage(wmi)?;
        let mut pa = pa::Skip::new();
        pa::calibrate(wmi, &mut pa, true)?;
        noise::load(wmi, noise::NOMINAL)?;
        noise::start(wmi, true)?;
        let mut iq = iq::Iq::new();
        iq.start(wmi, now)?;
        Ok(Self {
            iq,
            pa,
            next_short: now + IQ_INTERVAL_MS,
            next_long: now + LONG_INTERVAL_MS,
        })
    }

    pub const fn deadline(&self) -> u64 {
        self.next_short
    }

    pub fn tick<T: Transport>(&mut self, wmi: &mut Wmi<T>, now: u64) -> Result<(), Error> {
        if now < self.next_short {
            return Ok(());
        }
        self.next_short = now + IQ_INTERVAL_MS;
        let long = now >= self.next_long;
        if long {
            self.next_long = now + LONG_INTERVAL_MS;
        }
        if self.iq.pending() {
            self.iq.step(wmi, now)?;
            if !long {
                return Ok(());
            }
        }
        if long {
            if let Some(reading) = noise::read(wmi)? {
                noise::load(wmi, reading)?;
            }
            noise::start(wmi, false)?;
            pa::calibrate(wmi, &mut self.pa, false)?;
            self.iq.start(wmi, now)?;
        }
        Ok(())
    }
}
