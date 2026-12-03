use crate::error::Error;
use crate::fake::{Device, Op};
use crate::fixtures::connected;
use crate::reset;

fn awake() -> Device {
    let device = Device::new();
    device.state().registers.insert(0x7044, 2);
    device
}

#[test]
fn power_on_pulses_the_rtc_then_warm_resets_the_mac() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::power_on(&mut wmi).expect("power on");
    let state = device.state();
    assert_eq!(
        state.trace,
        [
            Op::Write(0x704C, 3),
            Op::Write(0x4000, 1),
            Op::Write(0x7040, 0),
            Op::Write(0x4000, 0),
            Op::Write(0x7040, 1),
            Op::Write(0x704C, 3),
            Op::Write(0x4000, 1),
            Op::Write(0x7000, 1),
            Op::Write(0x7000, 0),
            Op::Write(0x4000, 0),
        ]
    );
    assert_eq!(state.elapsed, 102);
}

#[test]
fn power_on_reports_the_rtc_register_when_the_chip_never_wakes() {
    let device = Device::new();
    let mut wmi = connected(&device);
    assert_eq!(reset::power_on(&mut wmi), Err(Error::Timeout(0x7044)));
}

#[test]
fn pll_is_programmed_for_2ghz_with_the_core_clock_switched_to_117_mhz() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::init_pll(&mut wmi).expect("pll");
    let state = device.state();
    assert_eq!(
        state.trace,
        [
            Op::Write(0x7014, 0x142C),
            Op::Write(0x5_0040, 0x304),
            Op::Write(0x7048, 2),
        ]
    );
    assert_eq!(state.elapsed, 600);
}

#[test]
fn chip_reset_is_cold_when_the_transmit_queues_were_enabled() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x0840, 1);
    device.state().trace.clear();
    reset::chip_reset(&mut wmi, false).expect("reset");
    assert!(device.state().trace.contains(&Op::Write(0x7000, 3)));
}

#[test]
fn chip_reset_is_cold_when_receive_was_enabled() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x0008, 4);
    device.state().trace.clear();
    reset::chip_reset(&mut wmi, false).expect("reset");
    assert!(device.state().trace.contains(&Op::Write(0x7000, 3)));
}

#[test]
fn chip_reset_is_warm_when_the_mac_was_idle() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::chip_reset(&mut wmi, false).expect("reset");
    let state = device.state();
    assert!(state.trace.contains(&Op::Write(0x7000, 1)));
    assert!(!state.trace.contains(&Op::Write(0x7000, 3)));
}

#[test]
fn first_chip_reset_holds_the_radio_in_reset_and_then_gates_the_mac() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::chip_reset(&mut wmi, true).expect("reset");
    let state = device.state();
    assert_eq!(state.trace.first(), Some(&Op::Write(0x5_0044, 0x20)));
    assert_eq!(state.trace.last(), Some(&Op::Write(0x5_0044, 0x4000)));
}

#[test]
fn later_chip_resets_leave_the_radio_reset_control_alone() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::chip_reset(&mut wmi, false).expect("reset");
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
    assert_eq!(reset::wake(&mut wmi), Err(Error::Timeout(0x7044)));
    assert!(device.state().trace.contains(&Op::Write(0x7040, 1)));
}

#[test]
fn wake_forces_the_rtc_awake_and_leaves_power_save() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    reset::wake(&mut wmi).expect("wake");
    let state = device.state();
    assert_eq!(
        state.trace,
        [Op::Rmw(0x704C, 1, 0), Op::Rmw(0x8004, 0, 0x4_0000)]
    );
}

#[test]
fn baseband_activation_waits_for_the_synthesizer_delay_from_the_chip() {
    let device = awake();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x9914, 0x4_03E8);
    device.state().trace.clear();
    reset::init_baseband(&mut wmi).expect("baseband");
    let state = device.state();
    assert_eq!(state.trace, [Op::Write(0x981C, 1)]);
    assert_eq!(state.elapsed, 200);
}
