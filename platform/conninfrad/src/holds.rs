//! The clients holding the conninfra block on.
//!
//! Invariant: the block is powered while at least one client holds it. A client is identified by its
//! badge, so a second request from the same client takes no second slot. The table is bounded, and a
//! full table refuses a new client rather than evicting one that still holds the block.

pub const CLIENT_SLOTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

#[derive(Debug)]
pub struct Holds {
    slots: [Option<u64>; CLIENT_SLOTS],
}

impl Default for Holds {
    fn default() -> Self {
        Self::new()
    }
}

impl Holds {
    pub const fn new() -> Self {
        Self {
            slots: [None; CLIENT_SLOTS],
        }
    }

    /// Records a hold by `client`. Returns `true` when this is the first holder, so the caller must
    /// power the block up.
    pub fn hold(&mut self, client: u64) -> Result<bool, Full> {
        if self.slots.contains(&Some(client)) {
            return Ok(false);
        }
        let first = self.slots.iter().all(Option::is_none);
        let free = self
            .slots
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(Full)?;
        *free = Some(client);
        Ok(first)
    }

    /// Drops the hold of `client`. Returns `true` only when that hold was present and no holder is left,
    /// so the caller powers the block down exactly once, after the last holder.
    pub fn release(&mut self, client: u64) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|slot| **slot == Some(client)) else {
            return false;
        };
        *slot = None;
        self.slots.iter().all(Option::is_none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rule: the block is powered by the first holder only. A second client must not power it up again,
    // or the start would run twice over a live block.
    #[test]
    fn only_the_first_holder_powers_the_block_up() {
        let mut holds = Holds::new();
        assert_eq!(holds.hold(7), Ok(true));
        assert_eq!(holds.hold(9), Ok(false));
    }

    // Rule: releasing one client keeps the block powered while another holds it. Powering it down under
    // a live client is the race the single owner exists to prevent.
    #[test]
    fn last_release_powers_the_block_down_and_an_earlier_release_does_not() {
        let mut holds = Holds::new();
        holds.hold(7).unwrap();
        holds.hold(9).unwrap();
        assert!(!holds.release(7));
        assert!(holds.release(9));
    }

    // Rule: a client that holds nothing releases nothing. A stray power-down from an idle client must not
    // report the block free, or the owner would revert steps that never ran.
    #[test]
    fn release_by_a_client_without_a_hold_reports_nothing_to_power_down() {
        let mut holds = Holds::new();
        assert!(!holds.release(55));
        holds.hold(7).unwrap();
        assert!(!holds.release(55));
    }

    // Rule: a repeated hold by one client takes one slot, so a client cannot fill the table by itself.
    #[test]
    fn repeated_hold_by_one_client_takes_one_slot() {
        let mut holds = Holds::new();
        for _ in 0..CLIENT_SLOTS + 1 {
            assert!(holds.hold(7).is_ok());
        }
        for client in 1..CLIENT_SLOTS as u64 {
            assert!(holds.hold(100 + client).is_ok());
        }
    }

    // Rule: a full table refuses a new client and keeps the holders it has. Evicting a holder would
    // power the block down under a client that still uses it.
    #[test]
    fn full_table_refuses_a_new_client_and_keeps_its_holders() {
        let mut holds = Holds::new();
        for client in 0..CLIENT_SLOTS as u64 {
            holds.hold(client).unwrap();
        }
        assert_eq!(holds.hold(99), Err(Full));
        assert!(!holds.release(99));
        assert_eq!(holds.hold(0), Ok(false));
    }
}
