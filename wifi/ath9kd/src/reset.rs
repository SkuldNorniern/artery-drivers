use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const RC: u32 = 0x4000;
const RC_AHB: u32 = 0x0000_0001;
const RC_HOSTIF: u32 = 0x0000_0100;
const INTR_SYNC_CAUSE: u32 = 0x4028;
const INTR_SYNC_ENABLE: u32 = 0x402C;
const SYNC_TIMEOUTS: u32 = 0x0000_1000 | 0x0000_2000;
const RTC_RC: u32 = 0x7000;
const RTC_RC_MASK: u32 = 0x3;
const RTC_RC_WARM: u32 = 0x1;
const RTC_RC_COLD: u32 = 0x2;
const RTC_PLL_CONTROL: u32 = 0x7014;
const RTC_RESET: u32 = 0x7040;
const RTC_STATUS: u32 = 0x7044;
const RTC_STATUS_MASK: u32 = 0xF;
const RTC_STATUS_SHUTDOWN: u32 = 0x1;
const RTC_STATUS_ON: u32 = 0x2;
const RTC_SLEEP_CLK: u32 = 0x7048;
const RTC_FORCE_DERIVED_CLK: u32 = 0x2;
const RTC_FORCE_WAKE: u32 = 0x704C;
const FORCE_WAKE_EN: u32 = 0x1;
const FORCE_WAKE_ON_INT: u32 = 0x2;
const STA_ID1: u32 = 0x8004;
const STA_ID1_POWER_SAVE: u32 = 0x0004_0000;
const TX_ENABLE: u32 = 0x0840;
const COMMAND: u32 = 0x0008;
const COMMAND_RX_ENABLE: u32 = 0x4;
const CORE_CLOCK_SELECT: u32 = 0x5_0040;
const CORE_CLOCK_117_MHZ: u32 = 0x304;
const POWER_DOWN_CONTROL: u32 = 0x5_0044;
const RADIO_RF_RESET: u32 = 0x20;
const GATE_MAC_CONTROL: u32 = 0x4000;
const PHY_ACTIVE: u32 = 0x981C;
const PHY_RX_DELAY: u32 = 0x9914;
const PHY_RX_DELAY_MASK: u32 = 0x3FFF;
const PLL_REFERENCE_DIVIDER: u32 = 5 << 10;
const PLL_DIVIDER_2GHZ: u32 = 0x2C;
const PLL_SETTLE_US: u32 = 100;
const PLL_CORE_CLOCK_DELAY_US: u32 = 500;
const BASE_ACTIVATE_US: u32 = 100;
const WAKE_ATTEMPTS: u32 = 200;
const WAKE_POLL_US: u32 = 50;
const RESET_HOLD_US: u32 = 100;
const RESET_TIMEOUT_US: u32 = 100_000;
const POWER_ON_PULSE_US: u32 = 2;
const FIRST_RESET_SETTLE_US: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Warm,
    Cold,
}

fn force_wake<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(RTC_FORCE_WAKE, FORCE_WAKE_EN | FORCE_WAKE_ON_INT)
}

fn reset_mac<T: Transport>(wmi: &mut Wmi<T>, kind: Kind) -> Result<(), Error> {
    force_wake(wmi)?;
    let timeouts = wmi.read(INTR_SYNC_CAUSE)? & SYNC_TIMEOUTS;
    if timeouts != 0 {
        wmi.put(INTR_SYNC_ENABLE, 0)?;
        wmi.put(RC, RC_HOSTIF | RC_AHB)?;
    } else {
        wmi.put(RC, RC_AHB)?;
    }
    let flags = match kind {
        Kind::Warm => RTC_RC_WARM,
        Kind::Cold => RTC_RC_WARM | RTC_RC_COLD,
    };
    wmi.put(RTC_RC, flags)?;
    wmi.pause(RESET_HOLD_US);
    wmi.put(RTC_RC, 0)?;
    wmi.wait(RTC_RC, RTC_RC_MASK, 0, RESET_TIMEOUT_US)?;
    wmi.put(RC, 0)
}

pub fn power_on<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    force_wake(wmi)?;
    wmi.put(RC, RC_AHB)?;
    wmi.put(RTC_RESET, 0)?;
    wmi.pause(POWER_ON_PULSE_US);
    wmi.put(RC, 0)?;
    wmi.put(RTC_RESET, 1)?;
    wmi.wait(RTC_STATUS, RTC_STATUS_MASK, RTC_STATUS_ON, RESET_TIMEOUT_US)?;
    reset_mac(wmi, Kind::Warm)
}

pub fn init_pll<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(RTC_PLL_CONTROL, PLL_REFERENCE_DIVIDER | PLL_DIVIDER_2GHZ)?;
    wmi.pause(PLL_CORE_CLOCK_DELAY_US);
    wmi.put(CORE_CLOCK_SELECT, CORE_CLOCK_117_MHZ)?;
    wmi.pause(PLL_SETTLE_US);
    wmi.put(RTC_SLEEP_CLK, RTC_FORCE_DERIVED_CLK)
}

pub fn wake<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    if wmi.read(RTC_STATUS)? & RTC_STATUS_MASK == RTC_STATUS_SHUTDOWN {
        power_on(wmi)?;
        init_pll(wmi)?;
    }
    wmi.set(RTC_FORCE_WAKE, FORCE_WAKE_EN)?;
    wmi.pause(WAKE_POLL_US);
    for _ in 0..WAKE_ATTEMPTS {
        if wmi.read(RTC_STATUS)? & RTC_STATUS_MASK == RTC_STATUS_ON {
            return wmi.clear(STA_ID1, STA_ID1_POWER_SAVE);
        }
        wmi.pause(WAKE_POLL_US);
        wmi.set(RTC_FORCE_WAKE, FORCE_WAKE_EN)?;
    }
    Err(Error::Timeout(RTC_STATUS))
}

pub fn chip_reset<T: Transport>(wmi: &mut Wmi<T>, first: bool) -> Result<(), Error> {
    if first {
        wmi.put(POWER_DOWN_CONTROL, RADIO_RF_RESET)?;
        wmi.pause(FIRST_RESET_SETTLE_US);
    }
    let busy = wmi.read(TX_ENABLE)? != 0 || wmi.read(COMMAND)? & COMMAND_RX_ENABLE != 0;
    let kind = if busy { Kind::Cold } else { Kind::Warm };
    reset_mac(wmi, kind)?;
    wake(wmi)?;
    init_pll(wmi)?;
    if first {
        wmi.put(POWER_DOWN_CONTROL, GATE_MAC_CONTROL)?;
        wmi.pause(FIRST_RESET_SETTLE_US);
    }
    Ok(())
}

pub fn init_baseband<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    let delay = wmi.read(PHY_RX_DELAY)? & PHY_RX_DELAY_MASK;
    wmi.put(PHY_ACTIVE, 1)?;
    wmi.pause(delay / 10 + BASE_ACTIVATE_US);
    Ok(())
}

pub fn deactivate_phy<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(PHY_ACTIVE, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Device, Op};
    use crate::fixtures::connected;

    fn awake() -> Device {
        let device = Device::new();
        device.state().registers.insert(0x7044, 2);
        device
    }

    #[test]
    fn power_on_reports_the_rtc_register_that_never_wakes() {
        let device = Device::new();
        let mut wmi = connected(&device);
        assert_eq!(power_on(&mut wmi), Err(Error::Timeout(0x7044)));
    }

    #[test]
    fn chip_reset_is_cold_when_transmit_queues_were_enabled() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x0840, 1);
        device.state().trace.clear();
        chip_reset(&mut wmi, false).expect("reset");
        assert!(device.state().trace.contains(&Op::Write(0x7000, 3)));
    }

    #[test]
    fn chip_reset_is_cold_when_receive_was_enabled() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x0008, 4);
        device.state().trace.clear();
        chip_reset(&mut wmi, false).expect("reset");
        assert!(device.state().trace.contains(&Op::Write(0x7000, 3)));
    }

    #[test]
    fn chip_reset_is_warm_when_the_mac_was_idle() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().trace.clear();
        chip_reset(&mut wmi, false).expect("reset");
        let state = device.state();
        assert!(state.trace.contains(&Op::Write(0x7000, 1)));
        assert!(!state.trace.contains(&Op::Write(0x7000, 3)));
    }

    #[test]
    fn first_chip_reset_holds_the_radio_in_reset_and_gates_the_mac_last() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().trace.clear();
        chip_reset(&mut wmi, true).expect("reset");
        let state = device.state();
        assert_eq!(state.trace.first(), Some(&Op::Write(0x5_0044, 0x20)));
        assert_eq!(state.trace.last(), Some(&Op::Write(0x5_0044, 0x4000)));
    }

    #[test]
    fn later_chip_resets_leave_the_radio_reset_control_alone() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().trace.clear();
        chip_reset(&mut wmi, false).expect("reset");
        assert!(
            !device
                .state()
                .trace
                .iter()
                .any(|op| matches!(op, Op::Write(0x5_0044, _)))
        );
    }

    #[test]
    fn wake_runs_the_power_on_sequence_when_the_rtc_reports_shutdown() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x7044, 1);
        assert_eq!(wake(&mut wmi), Err(Error::Timeout(0x7044)));
        assert!(device.state().trace.contains(&Op::Write(0x7040, 1)));
    }

    #[test]
    fn baseband_activation_enables_the_baseband_after_the_synthesizer_delay() {
        let device = awake();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x9914, 0x4_03E8);
        device.state().trace.clear();
        init_baseband(&mut wmi).expect("baseband");
        assert_eq!(device.state().trace, [Op::Write(0x981C, 1)]);
    }
}
