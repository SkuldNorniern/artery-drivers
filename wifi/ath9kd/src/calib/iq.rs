use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const TIMING_CONTROL_4: u32 = 0x9920;
const LOG_COUNT_MAX: u32 = 0x0000_F000;
const DO_CAL: u32 = 0x0001_0000;
const CORRECTION_ENABLE: u32 = 0x0000_0800;
const CORRECTION_I: u32 = 0x0000_07E0;
const CORRECTION_Q: u32 = 0x0000_001F;
const CAL_MODE: u32 = 0x99F0;
const MODE_IQ: u32 = 0;
const MEASURE_I: u32 = 0x9C10;
const MEASURE_Q: u32 = 0x9C14;
const MEASURE_CORRELATION: u32 = 0x9C18;
const LOG_COUNT: u32 = 10;
const TIMEOUT_MS: u64 = 30_000;
const NEGATIVE_LIMIT: u32 = 0x8000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Running { since: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iq {
    state: State,
}

pub fn coefficients(power_i: u32, power_q: u32, correlation: u32) -> Option<(u32, i32)> {
    let negative = correlation > NEGATIVE_LIMIT;
    let correlation = if negative {
        (u32::MAX - correlation).wrapping_add(1)
    } else {
        correlation
    };
    let i_denominator = (power_i / 2 + power_q / 2) / 128;
    let q_denominator = power_q / 64;
    if power_q == 0 || i_denominator == 0 || q_denominator == 0 {
        return None;
    }
    let mut i_coefficient = (correlation / i_denominator) & 0x3F;
    if !negative {
        i_coefficient = 0x40 - i_coefficient;
    }
    let q_coefficient = ((power_i / q_denominator) as i32 - 64).clamp(-16, 15);
    Some((i_coefficient, q_coefficient))
}

impl Iq {
    pub const fn new() -> Self {
        Self { state: State::Idle }
    }

    pub const fn pending(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    pub fn start<T: Transport>(&mut self, wmi: &mut Wmi<T>, now: u64) -> Result<(), Error> {
        wmi.field(TIMING_CONTROL_4, LOG_COUNT_MAX, LOG_COUNT)?;
        wmi.put(CAL_MODE, MODE_IQ)?;
        wmi.set(TIMING_CONTROL_4, DO_CAL)?;
        self.state = State::Running { since: now };
        Ok(())
    }

    pub fn step<T: Transport>(&mut self, wmi: &mut Wmi<T>, now: u64) -> Result<(), Error> {
        let State::Running { since } = self.state else {
            return Ok(());
        };
        if wmi.read(TIMING_CONTROL_4)? & DO_CAL != 0 {
            if now.saturating_sub(since) > TIMEOUT_MS {
                wmi.clear(TIMING_CONTROL_4, DO_CAL)?;
                self.state = State::Idle;
            }
            return Ok(());
        }
        let power_i = wmi.read(MEASURE_I)?;
        let power_q = wmi.read(MEASURE_Q)?;
        let correlation = wmi.read(MEASURE_CORRELATION)?;
        if let Some((i_coefficient, q_coefficient)) = coefficients(power_i, power_q, correlation) {
            wmi.field(TIMING_CONTROL_4, CORRECTION_I, i_coefficient)?;
            wmi.field(TIMING_CONTROL_4, CORRECTION_Q, q_coefficient as u32)?;
        }
        wmi.set(TIMING_CONTROL_4, CORRECTION_ENABLE)?;
        self.state = State::Idle;
        Ok(())
    }
}

impl Default for Iq {
    fn default() -> Self {
        Self::new()
    }
}
