//! IPPC power-up. The stock `mtu3.ko` writes these registers from its `ssusb_ip_sw_reset` and
//! `ssusb_set_power_state` routines; the offsets and the reset hold were read from its code.
//!
//! The power-up is split in two. `ready` makes every decision that can refuse, and it touches no
//! register. Only a `Ready` value can start `power_up`, so a refusal can never come after a write.

use crate::mmio::{Clock, Registers};
use crate::refusal::Refusal;

/// `ippc + 0`, bit 0: software reset of the IP. Set, held, then cleared.
const SW_RESET: u32 = 0x00;
const SW_RESET_BIT: u32 = 1;
/// The reset hold, in microseconds. The stock code calls `udelay(1)`.
const SW_RESET_HOLD_US: u32 = 1;
/// `ippc + 8`, bit 0: written only in host mode, after the software reset.
const HOST_TAIL: u32 = 0x08;
/// `ippc + 0x40` and `ippc + 0x44`: the power state request and its status.
const POWER_CONTROL: u32 = 0x40;
const POWER_STATUS: u32 = 0x44;
/// The bound on the power status poll. The bound is ours; the stock code uses a similar wait.
const POWER_TIMEOUT_NS: u64 = 20_000_000;
const POLL_STEP_US: u32 = 10;

/// The `dr_mode` values of `enum usb_dr_mode`. Values other than these four are not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Unknown,
    Host,
    Peripheral,
    Otg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockGate {
    /// clockd enabled every gate the bring-up needs.
    Proven,
    NotProven,
}

/// One power state request and its completion check: the status bits under `poll_mask` must equal
/// `poll_expect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerCase {
    pub value: u32,
    pub poll_mask: u32,
    pub poll_expect: u32,
}

/// The host power state the stock driver writes. `None` until the stock caller that selects it is
/// decoded, so host bring-up refuses rather than guessing a value.
pub const HOST_POWER_CASE: Option<PowerCase> = None;

/// Every decision the power-up depends on. Only `ready` builds one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ready {
    mode: Mode,
    power: PowerCase,
}

/// The IPPC decisions that refuse before any write, in the order the bring-up runs them. Each
/// entry is `None` when its decision passes, so the bring-up can log every refusal on the path.
pub fn refusals(clocks: ClockGate, mode: Mode, power: Option<PowerCase>) -> [Option<Refusal>; 3] {
    [
        (clocks == ClockGate::NotProven).then_some(Refusal::ClockGatesNotProven),
        (mode == Mode::Unknown).then_some(Refusal::ModeUnresolved),
        power.is_none().then_some(Refusal::HostPowerStateNotDecoded),
    ]
}

pub fn ready(clocks: ClockGate, mode: Mode, power: Option<PowerCase>) -> Result<Ready, Refusal> {
    if let Some(refusal) = refusals(clocks, mode, power).into_iter().flatten().next() {
        return Err(refusal);
    }
    let Some(power) = power else {
        return Err(Refusal::HostPowerStateNotDecoded);
    };
    Ok(Ready { mode, power })
}

pub fn power_up<R: Registers, C: Clock>(
    ippc: &mut R,
    clock: &mut C,
    ready: Ready,
) -> Result<(), Refusal> {
    modify(ippc, SW_RESET, |value| value | SW_RESET_BIT)?;
    clock.delay_us(SW_RESET_HOLD_US);
    modify(ippc, SW_RESET, |value| value & !SW_RESET_BIT)?;
    if ready.mode == Mode::Host {
        modify(ippc, HOST_TAIL, |value| value | SW_RESET_BIT)?;
    }
    if !ippc.put(POWER_CONTROL, ready.power.value) {
        return Err(Refusal::WindowRefused);
    }
    wait_power(ippc, clock, ready.power)
}

fn modify<R: Registers>(
    ippc: &mut R,
    offset: u32,
    change: impl FnOnce(u32) -> u32,
) -> Result<(), Refusal> {
    let value = ippc.get(offset).ok_or(Refusal::WindowRefused)?;
    if ippc.put(offset, change(value)) {
        Ok(())
    } else {
        Err(Refusal::WindowRefused)
    }
}

fn wait_power<R: Registers, C: Clock>(
    ippc: &mut R,
    clock: &mut C,
    power: PowerCase,
) -> Result<(), Refusal> {
    let start = clock.now_ns();
    loop {
        let status = ippc.get(POWER_STATUS).ok_or(Refusal::WindowRefused)?;
        if status & power.poll_mask == power.poll_expect {
            return Ok(());
        }
        if clock.now_ns().saturating_sub(start) >= POWER_TIMEOUT_NS {
            return Err(Refusal::PowerStateTimeout);
        }
        clock.delay_us(POLL_STEP_US);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Timer, Trace, Window};

    const CASE: PowerCase = PowerCase {
        value: 0x5f,
        poll_mask: 0x5f,
        poll_expect: 0x5f,
    };

    fn writes(trace: &Trace, offset: u32) -> Vec<usize> {
        trace
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, access)| matches!(access, Access::Write { offset: o, .. } if *o == offset))
            .map(|(index, _)| index)
            .collect()
    }

    #[test]
    fn an_unproven_clock_gate_refuses_startup_before_any_decision_is_made() {
        assert_eq!(
            ready(ClockGate::NotProven, Mode::Otg, Some(CASE)),
            Err(Refusal::ClockGatesNotProven)
        );
    }

    #[test]
    fn an_undecoded_host_power_state_refuses_startup() {
        assert_eq!(
            ready(ClockGate::Proven, Mode::Host, HOST_POWER_CASE),
            Err(Refusal::HostPowerStateNotDecoded)
        );
    }

    #[test]
    fn the_software_reset_is_held_and_released_before_the_power_state_is_written() {
        let trace = Trace::default();
        let mut ippc = Window::new(trace.clone());
        let mut timer = Timer::new(trace.clone());
        let ready = ready(ClockGate::Proven, Mode::Otg, Some(CASE)).unwrap();
        ippc.set(POWER_STATUS, 0x5f);

        power_up(&mut ippc, &mut timer, ready).unwrap();

        let set = writes(&trace, SW_RESET)[0];
        let release = writes(&trace, SW_RESET)[1];
        let power = writes(&trace, POWER_CONTROL)[0];
        assert!(set < release && release < power);
        assert!(
            trace.borrow()[set + 1..release]
                .iter()
                .any(|access| matches!(access, Access::Delay { .. }))
        );
    }

    #[test]
    fn the_host_tail_register_is_written_only_in_host_mode() {
        for (mode, expected) in [(Mode::Otg, 0), (Mode::Host, 1)] {
            let trace = Trace::default();
            let mut ippc = Window::new(trace.clone());
            let mut timer = Timer::new(trace.clone());
            ippc.set(POWER_STATUS, 0x5f);
            let ready = ready(ClockGate::Proven, mode, Some(CASE)).unwrap();

            power_up(&mut ippc, &mut timer, ready).unwrap();

            assert_eq!(writes(&trace, HOST_TAIL).len(), expected);
        }
    }

    #[test]
    fn a_power_status_that_never_settles_refuses_within_the_bound() {
        let trace = Trace::default();
        let mut ippc = Window::new(trace.clone());
        let mut timer = Timer::new(trace.clone());
        let ready = ready(ClockGate::Proven, Mode::Otg, Some(CASE)).unwrap();

        assert_eq!(
            power_up(&mut ippc, &mut timer, ready),
            Err(Refusal::PowerStateTimeout)
        );
        assert!(timer.now_ns() >= POWER_TIMEOUT_NS);
    }

    #[test]
    fn status_bits_outside_the_poll_mask_do_not_block_completion() {
        let trace = Trace::default();
        let mut ippc = Window::new(trace.clone());
        let mut timer = Timer::new(trace.clone());
        ippc.set(POWER_STATUS, 0xffff_ff00 | 0x5f);
        let ready = ready(ClockGate::Proven, Mode::Otg, Some(CASE)).unwrap();

        assert_eq!(power_up(&mut ippc, &mut timer, ready), Ok(()));
    }
}
