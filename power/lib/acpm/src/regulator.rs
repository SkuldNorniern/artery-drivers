//! Output state of the two S2MPS18 LDOs that power the touch controller, decoded from their
//! control registers. Only reads exist here: a rail is never enabled or retuned from this crate.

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
