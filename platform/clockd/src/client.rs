/// The number of client slots the badge space holds. A slot is a four-bit selector, as the SPMI
/// slave ids are, so no client needs a badge wider than the bus selector the kernel already stamps.
pub const CLIENT_SLOTS: u64 = 16;

/// The client slot a badge names. The kernel stamps `slot + 1`, so a zero badge names no client and
/// a badge past `CLIENT_SLOTS` names none either.
pub const fn slot_of_badge(badge: u64) -> Option<u8> {
    if badge == 0 || badge > CLIENT_SLOTS {
        return None;
    }
    Some((badge - 1) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_badge_names_no_client() {
        assert_eq!(slot_of_badge(0), None);
    }

    #[test]
    fn a_badge_past_the_slot_count_names_no_client() {
        assert_eq!(slot_of_badge(CLIENT_SLOTS), Some(15));
        assert_eq!(slot_of_badge(CLIENT_SLOTS + 1), None);
    }

    #[test]
    fn the_badge_names_slot_zero_as_badge_one() {
        assert_eq!(slot_of_badge(1), Some(0));
    }
}
