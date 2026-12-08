//! Control registers of the S2MPS18 LDOs, decoded and encoded. The enable field is bits 7..6 and
//! the selector is bits 5..0.

/// Control register of LDO33, the codec 1.8 V rail (`vdd_pmic_codec_1p8`).
pub const LDO33_CONTROL: u8 = 0x6A;
/// Control register of LDO34, the codec 1.2 V rail (`vdd_codec_1p2`).
pub const LDO34_CONTROL: u8 = 0x6B;
/// Control register of LDO35, the touch I/O rail (`tsp_io`, 1.8 V).
pub const LDO35_CONTROL: u8 = 0x6C;
/// Control register of LDO43, the touch analog rail (`tsp_avdd`, 3.0 V).
pub const LDO43_CONTROL: u8 = 0x74;

const ENABLE_MASK: u8 = 0xC0;
const SELECTOR_MASK: u8 = 0x3F;
const STEP_UV: u32 = 25_000;
const LDO_MIN1_UV: u32 = 700_000;
const LDO_MIN3_UV: u32 = 1_800_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailState {
    pub enabled: bool,
    pub selector: u8,
    pub microvolts: u32,
}

/// Decodes a control register of an LDO whose voltage is `minimum_uv + selector * 25 mV`.
pub fn decode(control: u8, minimum_uv: u32) -> RailState {
    let selector = control & SELECTOR_MASK;
    RailState {
        enabled: control & ENABLE_MASK != 0,
        selector,
        microvolts: minimum_uv + u32::from(selector) * STEP_UV,
    }
}

/// Enable field value that turns a rail on in normal mode (bits 7..6 = 0b11).
pub const ON: u8 = 0xC0;

/// The control value that sets a rail to `target_uv` and enables or disables it. `None` when
/// `target_uv` is below the regulator minimum or is not a 25 mV step above it.
pub fn control(target_uv: u32, minimum_uv: u32, on: bool) -> Option<u8> {
    let steps = target_uv.checked_sub(minimum_uv)? / STEP_UV;
    if target_uv.checked_sub(minimum_uv)? % STEP_UV != 0 || steps > u32::from(SELECTOR_MASK) {
        return None;
    }
    let enable = if on { ON } else { 0 };
    Some(enable | steps as u8)
}

/// LDO35 has the 0.7 V minimum range of the S2MPS18 LDO table.
pub fn decode_ldo35(control: u8) -> RailState {
    decode(control, LDO_MIN1_UV)
}

/// LDO43 has the 1.8 V minimum range.
pub fn decode_ldo43(control: u8) -> RailState {
    decode(control, LDO_MIN3_UV)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The touch rails of the stock tree: LDO35 is 1.8 V and LDO43 is 3.0 V, both with the
    // regulator minimum of their range.
    #[test]
    fn the_touch_rails_are_set_to_the_voltages_the_stock_tree_gives() {
        assert_eq!(control(1_800_000, LDO_MIN1_UV, true), Some(0xEC));
        assert_eq!(control(3_000_000, LDO_MIN3_UV, true), Some(0xF0));
        assert_eq!(decode_ldo35(0xEC).microvolts, 1_800_000);
        assert!(decode_ldo35(0xEC).enabled);
        assert_eq!(decode_ldo43(0xF0).microvolts, 3_000_000);
    }

    // A voltage off the 25 mV grid, or below the minimum, has no control value to write.
    #[test]
    fn a_voltage_off_the_grid_or_below_the_minimum_has_no_control_value() {
        assert_eq!(control(1_810_000, LDO_MIN1_UV, true), None);
        assert_eq!(control(1_000_000, LDO_MIN3_UV, true), None);
    }

    #[test]
    fn a_disabled_control_value_keeps_the_selector_and_clears_the_enable_bits() {
        assert_eq!(control(1_800_000, LDO_MIN1_UV, false), Some(0x2C));
    }

    // The enable bits are 7..6 of the control register: any nonzero mode is on.
    #[test]
    fn a_rail_is_enabled_when_either_enable_bit_is_set() {
        assert!(!decode_ldo35(0x2C).enabled);
        assert!(decode_ldo35(0x80 | 0x2C).enabled);
        assert!(decode_ldo43(0x40 | 0x30).enabled);
    }

    // 1.8 V on LDO35 and 3.0 V on LDO43 are the selectors the touch node's regulator-min and
    // regulator-max values resolve to, so a wrong step or minimum shows up here.
    #[test]
    fn a_selector_adds_25_mv_steps_to_the_rail_minimum() {
        assert_eq!(decode_ldo35(0x2C).microvolts, 1_800_000);
        assert_eq!(decode_ldo43(0x30).microvolts, 3_000_000);
    }
}
