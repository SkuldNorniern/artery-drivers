//! Clock divider and sample/step counts for a bus speed.
//!
//! The SCL period is `2 * sample * step` cycles of the divided source clock. The search keeps the
//! finest divider that still reaches the target, so the produced rate never exceeds the target.

/// Largest sample count the timing register holds (3 bits, stored minus one).
const MAX_SAMPLE: u32 = 8;
/// Largest step count the timing register holds (6 bits, stored minus one).
const MAX_STEP: u32 = 64;
/// Largest clock divider the clock divider register holds (8 bits, stored minus one).
const MAX_CLOCK_DIV: u32 = 256;
/// Fast mode plus is the fastest rate this host driver runs.
pub const MAX_SPEED_HZ: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// Value for the clock divider register, the divider minus one.
    pub clock_div: u32,
    /// Value for the timing register: `(sample - 1) << 8 | (step - 1)`.
    pub timing: u32,
    /// Value for the extended configuration register, which depends on the standard or fast start.
    pub ext_conf: u32,
}

/// The timing for a bus at `target_hz`, given the clock the controller takes its main clock from.
/// Returns `None` when no divider and count pair reaches the target, or the target is above the
/// fast mode plus limit.
pub fn for_speed(source_hz: u32, target_hz: u32) -> Option<Timing> {
    if target_hz == 0 || target_hz > MAX_SPEED_HZ {
        return None;
    }
    let ext_conf = if target_hz <= 100_000 {
        super::register::EXT_CONF_STANDARD
    } else {
        super::register::EXT_CONF_FAST
    };
    for clock_div in 1..=MAX_CLOCK_DIV {
        let src = source_hz / clock_div;
        let Some((sample, step)) = counts(src, target_hz) else {
            continue;
        };
        return Some(Timing {
            clock_div: clock_div - 1,
            timing: ((sample - 1) << 8) | (step - 1),
            ext_conf,
        });
    }
    None
}

/// The sample and step counts whose product is the smallest that keeps the rate at or below the
/// target.
fn counts(src: u32, target_hz: u32) -> Option<(u32, u32)> {
    let half_periods = src.div_ceil(2 * target_hz);
    if half_periods == 0 || half_periods > MAX_SAMPLE * MAX_STEP {
        return None;
    }
    let sample = half_periods.min(MAX_SAMPLE);
    let step = half_periods.div_ceil(sample);
    (step <= MAX_STEP).then_some((sample, step))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(source_hz: u32, t: Timing) -> u64 {
        let div = u64::from(t.clock_div) + 1;
        let sample = u64::from(t.timing >> 8) + 1;
        let step = u64::from(t.timing & 0x3f) + 1;
        u64::from(source_hz) / div / (2 * sample * step)
    }

    #[test]
    fn produced_rate_never_exceeds_the_target() {
        for source in [26_000_000, 52_000_000, 104_000_000] {
            for target in [100_000, 400_000, 1_000_000] {
                let t = for_speed(source, target).expect("a divider reaches this target");
                assert!(rate(source, t) <= u64::from(target), "{source} {target}");
            }
        }
    }

    #[test]
    fn count_fields_stay_inside_the_register_widths() {
        let t = for_speed(26_000_000, 1_000_000).expect("fast mode plus");
        assert!(t.timing >> 8 < MAX_SAMPLE);
        assert!(t.timing & 0xff < MAX_STEP);
        assert!(t.clock_div < MAX_CLOCK_DIV);
    }

    #[test]
    fn target_above_fast_mode_plus_is_refused() {
        assert_eq!(for_speed(26_000_000, 1_000_001), None);
        assert_eq!(for_speed(26_000_000, 0), None);
    }
}
