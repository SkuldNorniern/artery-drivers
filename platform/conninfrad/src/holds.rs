//! The sessions holding the conninfra block on.
//!
//! Invariant: the block is powered while at least one session holds it. A session is a client
//! connection: when it closes, its hold is released with it, so a client that exits or faults cannot
//! keep the block powered. The table grows with the number of sessions. Growth fails only when the
//! allocator refuses, and then the new session is refused and no other session is touched.

use crate::lend::{self, Lease, Refusal, Span};
use alloc::vec::Vec;
use artery_abi::wait::CapabilityHandle;
use conninfraproto::Slice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused;

#[derive(Debug, Clone, Copy)]
pub struct Session {
    pub id: u64,
    pub endpoint: CapabilityHandle,
    holding: bool,
}

#[derive(Debug)]
pub struct Holds {
    sessions: Vec<Session>,
    leases: Vec<Lease>,
    next: u64,
}

impl Default for Holds {
    fn default() -> Self {
        Self::new()
    }
}

impl Holds {
    pub const fn new() -> Self {
        Self {
            sessions: Vec::new(),
            leases: Vec::new(),
            next: 0,
        }
    }

    /// Adds a session. Its id is never reused, so a stale event cannot reach a newer session.
    pub fn open(&mut self, endpoint: CapabilityHandle) -> Result<u64, Refused> {
        self.sessions.try_reserve(1).map_err(|_| Refused)?;
        let id = self.next;
        self.next += 1;
        self.sessions.push(Session {
            id,
            endpoint,
            holding: false,
        });
        Ok(id)
    }

    pub fn endpoint(&self, id: u64) -> Option<CapabilityHandle> {
        self.sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.endpoint)
    }

    /// Records a hold by session `id`. Returns `true` when this is the first holder, so the caller must
    /// power the block up. A session that already holds takes nothing new.
    pub fn hold(&mut self, id: u64) -> Result<bool, Refused> {
        let first = self.holders() == 0;
        let session = self
            .sessions
            .iter_mut()
            .find(|session| session.id == id)
            .ok_or(Refused)?;
        if session.holding {
            return Ok(false);
        }
        session.holding = true;
        Ok(first)
    }

    /// Drops the hold of session `id`. Returns `true` only when that session held and no holder is left,
    /// so the caller powers the block down exactly once, after the last holder.
    pub fn release(&mut self, id: u64) -> bool {
        let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) else {
            return false;
        };
        if !session.holding {
            return false;
        }
        session.holding = false;
        self.holders() == 0
    }

    /// Removes session `id`, releasing its hold and every lend it holds. Returns `true` when that was
    /// the last holder.
    pub fn close(&mut self, id: u64) -> bool {
        let last = self.release(id);
        self.sessions.retain(|session| session.id != id);
        self.leases.retain(|lease| lease.session != id);
        last
    }

    /// Records a lend of `slice` at `span` to session `id`, if the region and the live lends allow it.
    /// The record is removed when the session closes.
    pub fn lend(&mut self, id: u64, slice: Slice, span: Span, region: Span) -> Result<(), Refusal> {
        if self.endpoint(id).is_none() {
            return Err(Refusal::UnknownSession);
        }
        lend::admit(&self.leases, region, id, slice, span)?;
        self.leases.try_reserve(1).map_err(|_| Refusal::NoRoom)?;
        self.leases.push(Lease {
            session: id,
            slice,
            span,
        });
        Ok(())
    }

    /// The live lends, for checks and tests.
    pub fn leases(&self) -> &[Lease] {
        &self.leases
    }

    fn holders(&self) -> usize {
        self.sessions
            .iter()
            .filter(|session| session.holding)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(value: u32) -> CapabilityHandle {
        CapabilityHandle {
            index: u64::from(value),
            generation: 1,
            rights: 0,
            reserved: 0,
        }
    }

    // Rule: the block is powered by the first holder only. A second session must not power it up again,
    // or the start would run twice over a live block.
    #[test]
    fn only_the_first_holder_powers_the_block_up() {
        let mut holds = Holds::new();
        let first = holds.open(handle(1)).unwrap();
        let second = holds.open(handle(2)).unwrap();
        assert_eq!(holds.hold(first), Ok(true));
        assert_eq!(holds.hold(second), Ok(false));
    }

    // Rule: releasing one session keeps the block powered while another holds it. Powering it down under
    // a live client is the race the single owner exists to prevent.
    #[test]
    fn last_release_powers_the_block_down_and_an_earlier_release_does_not() {
        let mut holds = Holds::new();
        let a = holds.open(handle(1)).unwrap();
        let b = holds.open(handle(2)).unwrap();
        holds.hold(a).unwrap();
        holds.hold(b).unwrap();
        assert!(!holds.release(a));
        assert!(holds.release(b));
    }

    // Rule: a session that closes while it holds the block releases the hold with it. A client that
    // faults must not keep the block powered for the other clients forever.
    #[test]
    fn closing_a_holding_session_releases_its_hold() {
        let mut holds = Holds::new();
        let a = holds.open(handle(1)).unwrap();
        holds.hold(a).unwrap();
        assert!(holds.close(a));
        assert_eq!(holds.endpoint(a), None);
    }

    // Rule: a session that holds nothing releases nothing. A stray power-down from an idle session must
    // not report the block free, or the owner would revert steps that never ran.
    #[test]
    fn release_by_a_session_without_a_hold_reports_nothing_to_power_down() {
        let mut holds = Holds::new();
        let idle = holds.open(handle(1)).unwrap();
        let holding = holds.open(handle(2)).unwrap();
        holds.hold(holding).unwrap();
        assert!(!holds.release(idle));
        assert!(!holds.close(idle));
    }

    // Rule: the table has no fixed size. Opening many sessions keeps every one of them addressable, so
    // a busy machine never refuses a client only because a constant was reached.
    #[test]
    fn sessions_beyond_any_fixed_count_stay_addressable() {
        let mut holds = Holds::new();
        let ids: Vec<u64> = (0..64)
            .map(|value| holds.open(handle(value)).unwrap())
            .collect();
        for id in &ids {
            assert!(holds.endpoint(*id).is_some());
        }
    }

    // Rule: a hold by an unknown session is refused and changes nothing. A request on a closed session
    // must not power the block up for a holder that does not exist.
    #[test]
    fn hold_by_an_unknown_session_is_refused() {
        let mut holds = Holds::new();
        assert_eq!(holds.hold(99), Err(Refused));
    }
}
