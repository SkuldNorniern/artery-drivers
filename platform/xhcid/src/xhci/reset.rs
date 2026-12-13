//! Host controller reset, xHCI 1.2 section 4.2. The run/stop bit is cleared and the halt observed
//! before `HCRST` is set, because the controller ignores a reset requested while it runs. Each wait
//! is bounded by the clock, not by a count of reads.

use crate::mmio::{Clock, Registers};
use crate::refusal::Refusal;

/// Operational register offsets, counted from the operational base.
const USBCMD: u32 = 0x00;
const USBSTS: u32 = 0x04;

const RUN_STOP: u32 = 1 << 0;
const HOST_CONTROLLER_RESET: u32 = 1 << 1;
const HC_HALTED: u32 = 1 << 0;
const CONTROLLER_NOT_READY: u32 = 1 << 11;

/// The bound on each wait. The spec gives no figure for the halt; this is the limit of the driver.
const WAIT_NS: u64 = 1_000_000_000;
const POLL_STEP_US: u32 = 100;

/// Resets the controller whose operational registers start at `operational` in the window.
pub fn reset<R: Registers, C: Clock>(
    window: &mut R,
    clock: &mut C,
    operational: u32,
) -> Result<(), Refusal> {
    let status = window
        .get(operational + USBSTS)
        .ok_or(Refusal::WindowRefused)?;
    if status & HC_HALTED == 0 {
        let command = window
            .get(operational + USBCMD)
            .ok_or(Refusal::WindowRefused)?;
        if !window.put(operational + USBCMD, command & !RUN_STOP) {
            return Err(Refusal::WindowRefused);
        }
        wait_until(window, clock, operational + USBSTS, HC_HALTED, HC_HALTED)
            .map_err(|_| Refusal::NotHalted)?;
    }

    let command = window
        .get(operational + USBCMD)
        .ok_or(Refusal::WindowRefused)?;
    if !window.put(operational + USBCMD, command | HOST_CONTROLLER_RESET) {
        return Err(Refusal::WindowRefused);
    }
    wait_until(
        window,
        clock,
        operational + USBCMD,
        HOST_CONTROLLER_RESET,
        0,
    )
    .map_err(|_| Refusal::ResetTimeout)?;
    wait_until(window, clock, operational + USBSTS, CONTROLLER_NOT_READY, 0)
        .map_err(|_| Refusal::ResetTimeout)
}

/// Polls `offset` until `value & mask == expect`, or fails once `WAIT_NS` has passed.
fn wait_until<R: Registers, C: Clock>(
    window: &mut R,
    clock: &mut C,
    offset: u32,
    mask: u32,
    expect: u32,
) -> Result<(), ()> {
    let start = clock.now_ns();
    loop {
        let value = window.get(offset).ok_or(())?;
        if value & mask == expect {
            return Ok(());
        }
        if clock.now_ns().saturating_sub(start) >= WAIT_NS {
            return Err(());
        }
        clock.delay_us(POLL_STEP_US);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Timer, Trace, Window};

    const OPERATIONAL: u32 = 0x20;

    #[test]
    fn host_reset_is_requested_only_after_the_run_bit_is_cleared_and_halt_seen() {
        let trace = Trace::default();
        let mut window = Window::new(trace.clone());
        let mut clock = Timer::new(trace.clone());
        window.set(OPERATIONAL + USBCMD, RUN_STOP);
        window.queue(OPERATIONAL + USBSTS, &[0, HC_HALTED]);
        window.queue(OPERATIONAL + USBCMD, &[RUN_STOP, 0, 0]);

        reset(&mut window, &mut clock, OPERATIONAL).unwrap();

        let halt_seen = trace.borrow().iter().position(|access| {
            matches!(access, Access::Read { offset, value } if *offset == OPERATIONAL + USBSTS && value & HC_HALTED != 0)
        });
        let run_stop_cleared = trace.borrow().iter().position(|access| {
            matches!(access, Access::Write { offset, value } if *offset == OPERATIONAL + USBCMD && value & RUN_STOP == 0)
        });
        let host_reset_set = trace.borrow().iter().position(|access| {
            matches!(access, Access::Write { offset, value } if *offset == OPERATIONAL + USBCMD && value & HOST_CONTROLLER_RESET != 0)
        });
        assert!(run_stop_cleared.unwrap() < halt_seen.unwrap());
        assert!(halt_seen.unwrap() < host_reset_set.unwrap());
    }

    #[test]
    fn a_controller_that_never_halts_refuses_before_host_reset_is_requested() {
        let trace = Trace::default();
        let mut window = Window::new(trace.clone());
        let mut clock = Timer::new(trace.clone());
        window.set(OPERATIONAL + USBCMD, RUN_STOP);

        assert_eq!(
            reset(&mut window, &mut clock, OPERATIONAL),
            Err(Refusal::NotHalted)
        );
        assert!(
            trace
                .borrow()
                .iter()
                .all(|access| !matches!(access, Access::Write { value, .. } if value & HOST_CONTROLLER_RESET != 0))
        );
        assert!(clock.now_ns() >= WAIT_NS);
    }

    #[test]
    fn a_reset_bit_that_never_self_clears_refuses_within_the_bound() {
        let trace = Trace::default();
        let mut window = Window::new(trace.clone());
        let mut clock = Timer::new(trace.clone());
        window.set(OPERATIONAL + USBSTS, HC_HALTED);

        assert_eq!(
            reset(&mut window, &mut clock, OPERATIONAL),
            Err(Refusal::ResetTimeout)
        );
        assert!(clock.now_ns() >= WAIT_NS);
    }
}
