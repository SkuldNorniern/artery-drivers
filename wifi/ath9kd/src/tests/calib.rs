use crate::calib::iq::{self, Iq};
use crate::calib::pa::{self, Skip};
use crate::calib::{Calibration, noise};
use crate::error::Error;
use crate::fake::{Device, Op};
use crate::fixtures::connected;

const AGC: u32 = 0x9860;
const TIMING: u32 = 0x9920;

fn quiet() -> Device {
    let device = Device::new();
    {
        let mut state = device.state();
        state.clears.insert(AGC, (0x3, 0));
        state.clears.insert(TIMING, (0x1_0000, 0));
    }
    device
}

#[test]
fn init_runs_leakage_calibration_then_pa_then_loads_the_noise_floor_and_starts_iq() {
    let device = quiet();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    Calibration::init(&mut wmi, 0).expect("calibration");
    let state = device.state();
    let first = |op: Op| state.trace.iter().position(|seen| *seen == op).expect("op");
    let leakage = first(Op::Rmw(0xA358, 2, 0));
    let pa = first(Op::Write(0x7868, 0xCA03_58A0));
    let load = first(Op::Rmw(0x9864, 0x114, 0x1FF));
    let iq = first(Op::Write(0x99F0, 0));
    assert!(leakage < pa && pa < load && load < iq);
}

#[test]
fn leakage_calibration_reports_the_agc_register_when_it_never_completes() {
    let device = Device::new();
    let mut wmi = connected(&device);
    assert_eq!(
        Calibration::init(&mut wmi, 0).map(|_| ()),
        Err(Error::Timeout(AGC))
    );
}

#[test]
fn pa_calibration_restores_every_analog_register_it_touched() {
    let device = Device::new();
    let mut wmi = connected(&device);
    {
        let mut state = device.state();
        for (index, address) in [
            0x786C, 0x7854, 0x7820, 0x7824, 0x7868, 0x783C, 0x7838, 0x7828,
        ]
        .into_iter()
        .enumerate()
        {
            state.registers.insert(address, 0x1111_0000 + index as u32);
        }
        state.registers.insert(0x7840, 1);
    }
    let mut skip = Skip::new();
    pa::calibrate(&mut wmi, &mut skip, true).expect("pa");
    let state = device.state();
    for (index, address) in [
        0x786C, 0x7854, 0x7820, 0x7824, 0x7868, 0x783C, 0x7838, 0x7828,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(state.registers[&address], 0x1111_0000 + index as u32);
    }
    assert_eq!(state.registers[&0x7834] & 1, 1);
    assert_eq!(state.registers[&0x9808] & (1 << 27), 0);
    assert!(state.elapsed >= 36);
}

#[test]
fn pa_offset_search_takes_each_bit_from_the_comparator_output() {
    let search = |comparator: u32| {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x7840, comparator);
        let mut skip = Skip::new();
        pa::calibrate(&mut wmi, &mut skip, true).expect("pa");
        let value = device.state().registers[&0x7834];
        (value >> 20) & 0x7F
    };
    assert_eq!(search(1), 0x7E);
    assert_eq!(search(0), 0);
}

#[test]
fn unchanged_pa_offset_doubles_the_skip_interval_up_to_eight() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut skip = Skip::new();
    pa::calibrate(&mut wmi, &mut skip, true).expect("first");
    let mut ran = 0;
    for _ in 0..40 {
        let before = device.state().sent.len();
        pa::calibrate(&mut wmi, &mut skip, false).expect("later");
        if device.state().sent.len() != before {
            ran += 1;
        }
    }
    assert!((4..=6).contains(&ran), "ran {ran} times");
}

#[test]
fn skipped_pa_calibration_touches_no_register() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut skip = Skip::new();
    pa::calibrate(&mut wmi, &mut skip, true).expect("first");
    pa::calibrate(&mut wmi, &mut skip, false).expect("second runs");
    let before = device.state().sent.len();
    pa::calibrate(&mut wmi, &mut skip, false).expect("third skips");
    assert_eq!(device.state().sent.len(), before);
}

#[test]
fn iq_coefficients_follow_the_measured_power_and_correlation_sign() {
    assert_eq!(iq::coefficients(0x1_0000, 0x8000, 0x1000), Some((54, 15)));
    assert_eq!(
        iq::coefficients(0x1_0000, 0x8000, 0xFFFF_F000),
        Some((10, 15))
    );
    assert_eq!(iq::coefficients(0x4000, 0x8000, 0x1000), Some((43, -16)));
}

#[test]
fn iq_coefficients_are_withheld_when_the_measurement_is_degenerate() {
    assert_eq!(iq::coefficients(0x1000, 0, 5), None);
    assert_eq!(iq::coefficients(0, 0x40, 5), None);
    assert_eq!(iq::coefficients(0x100, 0x20, 5), None);
}

#[test]
fn iq_calibration_programs_the_correction_once_the_hardware_finishes() {
    let device = Device::new();
    let mut wmi = connected(&device);
    {
        let mut state = device.state();
        state.registers.insert(0x9C10, 0x1_0000);
        state.registers.insert(0x9C14, 0x8000);
        state.registers.insert(0x9C18, 0x1000);
    }
    let mut calibration = Iq::new();
    calibration.start(&mut wmi, 0).expect("start");
    assert_eq!(device.state().registers[&TIMING] & 0x1_F000, 0x1_A000);
    calibration.step(&mut wmi, 10).expect("still running");
    assert!(calibration.pending());
    device.state().registers.insert(TIMING, 0xA000);
    calibration.step(&mut wmi, 20).expect("finished");
    assert!(!calibration.pending());
    let timing = device.state().registers[&TIMING];
    assert_eq!(timing & 0x7E0, 54 << 5);
    assert_eq!(timing & 0x1F, 15);
    assert_eq!(timing & 0x800, 0x800);
}

#[test]
fn iq_calibration_that_never_finishes_is_abandoned_after_thirty_seconds() {
    let device = Device::new();
    let mut wmi = connected(&device);
    let mut calibration = Iq::new();
    calibration.start(&mut wmi, 100).expect("start");
    calibration.step(&mut wmi, 20_000).expect("waiting");
    assert!(calibration.pending());
    calibration.step(&mut wmi, 31_000).expect("abandoned");
    assert!(!calibration.pending());
    assert_eq!(device.state().registers[&TIMING] & 0x1_0000, 0);
}

#[test]
fn noise_floor_load_writes_the_value_then_restores_the_ceiling() {
    let device = quiet();
    let mut wmi = connected(&device);
    device.state().trace.clear();
    noise::load(&mut wmi, noise::NOMINAL).expect("load");
    let state = device.state();
    assert_eq!(state.trace.first(), Some(&Op::Rmw(0x9864, 0x114, 0x1FF)));
    assert_eq!(state.trace.last(), Some(&Op::Rmw(0x9864, 0x19C, 0x1FF)));
    assert_eq!(state.registers[&0x9864] & 0x1FF, 0x19C);
}

#[test]
fn noise_floor_load_restarts_a_measurement_that_was_running() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().registers.insert(AGC, 0x8002 | 0x2_0000);
    device.state().clears.insert(AGC, (0x2, 1));
    device.state().trace.clear();
    noise::load(&mut wmi, -110).expect("load");
    let state = device.state();
    assert!(state.trace.contains(&Op::Rmw(AGC, 0x8000, 0)));
    assert!(state.trace.contains(&Op::Rmw(AGC, 0x2_0000, 0)));
    assert_eq!(state.trace[state.trace.len() - 2], Op::Rmw(AGC, 2, 0));
}

#[test]
fn noise_floor_reading_is_sign_extended_and_clamped_to_the_chip_limits() {
    let reading = |nine_bits: u32, busy: bool| {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x9864, nine_bits << 20);
        device
            .state()
            .registers
            .insert(AGC, if busy { 2 } else { 0 });
        noise::read(&mut wmi).expect("read")
    };
    assert_eq!(reading(512 - 120, false), Some(-120));
    assert_eq!(reading(512 - 130, false), Some(-118));
    assert_eq!(reading(512 - 100, false), Some(-116));
    assert_eq!(reading(512 - 120, true), None);
}

#[test]
fn start_noise_floor_calibration_updates_or_freezes_the_baseband_value() {
    let device = Device::new();
    let mut wmi = connected(&device);
    noise::start(&mut wmi, true).expect("update");
    assert_eq!(device.state().registers[&AGC] & 0x2_8002, 0x8002);
    noise::start(&mut wmi, false).expect("freeze");
    assert_eq!(device.state().registers[&AGC] & 0x2_8002, 0x2_8002);
}

#[test]
fn periodic_calibration_waits_for_its_interval_and_runs_the_long_cycle_every_thirty_seconds() {
    let device = quiet();
    let mut wmi = connected(&device);
    let mut calibration = Calibration::init(&mut wmi, 0).expect("init");
    let before = device.state().sent.len();
    calibration.tick(&mut wmi, 500).expect("too early");
    assert_eq!(device.state().sent.len(), before);
    device.state().trace.clear();
    calibration.tick(&mut wmi, 1_000).expect("short");
    let short = device.state().sent.len();
    assert!(short > before);
    assert!(
        !device
            .state()
            .trace
            .iter()
            .any(|op| matches!(op, Op::Write(0x7868, _)))
    );
    device.state().trace.clear();
    calibration.tick(&mut wmi, 30_500).expect("long");
    let state = device.state();
    assert!(state.trace.contains(&Op::Write(0x7868, 0xCA03_58A0)));
    assert!(state.trace.contains(&Op::Write(0x99F0, 0)));
    assert!(calibration.deadline() > 30_500);
}
