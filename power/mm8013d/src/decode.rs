//! Decoding of the MM8013 word registers. Each function takes the raw 16-bit word of one register.

/// The state of charge the gauge shows, which the driver reports as the battery percentage. The
/// gauge's own figure is two points low, so the vendor adds two and stops at one hundred.
pub fn capacity_percent(raw: u16) -> u8 {
    raw.saturating_add(2).min(100) as u8
}

/// A current register is a signed word. The sign is the direction of the current: positive
/// while the battery charges.
pub fn current_signed(raw: u16) -> i16 {
    raw as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_adds_two_points_and_never_passes_one_hundred() {
        assert_eq!(capacity_percent(0), 2);
        assert_eq!(capacity_percent(98), 100);
        assert_eq!(capacity_percent(100), 100);
        assert_eq!(capacity_percent(u16::MAX), 100);
    }

    #[test]
    fn a_current_word_above_0x8000_is_a_discharge() {
        assert_eq!(current_signed(0xfff6), -10);
        assert_eq!(current_signed(0x000a), 10);
    }
}
