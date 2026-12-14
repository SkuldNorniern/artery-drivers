//! Lends of slices of the conninfra EMI to clients.
//!
//! Invariant: a lend lies inside the owner's region, no two live lends overlap, and one session holds
//! at most one lend per slice. A lend belongs to the session that asked for it and is dropped with
//! that session, so a client that exits or faults frees its slice for the next client.

use conninfraproto::Slice;

/// A byte range of the EMI, from the start of the region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub length: u64,
}

impl Span {
    /// True when the span lies inside `region`. A span that wraps past the end of the address space
    /// is outside every region.
    pub fn within(self, region: Span) -> bool {
        let (Some(end), Some(region_end)) = (
            self.offset.checked_add(self.length),
            region.offset.checked_add(region.length),
        ) else {
            return false;
        };
        self.offset >= region.offset && end <= region_end
    }

    /// True when the two spans share at least one byte.
    pub fn overlaps(self, other: Span) -> bool {
        self.offset < other.offset.saturating_add(other.length)
            && other.offset < self.offset.saturating_add(self.length)
    }
}

/// Why a lend was not made. Each case is a separate fact the client can read from the reply step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    OutsideRegion,
    AlreadyLent,
    Overlaps,
    UnknownSession,
    NoRoom,
}

/// A live lend: the slice a session holds and where it sits in the EMI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    pub session: u64,
    pub slice: Slice,
    pub span: Span,
}

/// Checks a request for a lend against the region and the live leases. `Ok` means it may be recorded.
pub fn admit(
    leases: &[Lease],
    region: Span,
    session: u64,
    slice: Slice,
    span: Span,
) -> Result<(), Refusal> {
    if !span.within(region) {
        return Err(Refusal::OutsideRegion);
    }
    if leases
        .iter()
        .any(|lease| lease.session == session && lease.slice == slice)
    {
        return Err(Refusal::AlreadyLent);
    }
    if leases.iter().any(|lease| lease.span.overlaps(span)) {
        return Err(Refusal::Overlaps);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: Span = Span {
        offset: 0x1000,
        length: 0x1000,
    };

    // Rule: a slice that lies wholly inside the region is accepted, including one that ends exactly at
    // the region end. A stricter bound would refuse the last byte of a ring.
    #[test]
    fn a_slice_inside_the_region_is_admitted() {
        let tail = Span {
            offset: 0x1800,
            length: 0x800,
        };
        assert_eq!(admit(&[], REGION, 1, Slice::Beif, tail), Ok(()));
    }

    // Rule: a slice that runs past the region end is refused, and so is one whose offset plus length
    // wraps the address space. The wrapped sum would look small and pass a naive bound check.
    #[test]
    fn a_slice_past_the_region_end_or_wrapping_is_refused() {
        let past = Span {
            offset: 0x1800,
            length: 0x900,
        };
        let wrapping = Span {
            offset: u64::MAX - 1,
            length: 4,
        };
        assert_eq!(
            admit(&[], REGION, 1, Slice::Beif, past),
            Err(Refusal::OutsideRegion)
        );
        assert_eq!(
            admit(&[], REGION, 1, Slice::Beif, wrapping),
            Err(Refusal::OutsideRegion)
        );
    }

    // Rule: two live lends never share a byte, so one client's writes cannot land in another client's
    // ring. The second request is refused while the first is live.
    #[test]
    fn two_slices_that_share_a_byte_cannot_both_be_lent() {
        let first = Span {
            offset: 0x1000,
            length: 0x800,
        };
        let second = Span {
            offset: 0x17ff,
            length: 0x100,
        };
        let leases = [Lease {
            session: 1,
            slice: Slice::Beif,
            span: first,
        }];
        assert_eq!(
            admit(&leases, REGION, 2, Slice::Wfdma, second),
            Err(Refusal::Overlaps)
        );
    }

    // Rule: a session asking twice for the same slice is refused the second time, so one client
    // cannot accumulate handles to the same ring.
    #[test]
    fn a_session_cannot_lend_the_same_slice_twice() {
        let span = Span {
            offset: 0x1000,
            length: 0x100,
        };
        let leases = [Lease {
            session: 1,
            slice: Slice::Beif,
            span,
        }];
        assert_eq!(
            admit(&leases, REGION, 1, Slice::Beif, span),
            Err(Refusal::AlreadyLent)
        );
    }

    // Rule: a lend is dropped with the session that holds it. The next client can then lend the same
    // bytes, and the closed client's slice is not reachable through the table.
    #[test]
    fn closing_a_session_frees_its_slice_for_the_next_client() {
        use crate::holds::Holds;
        use artery_abi::wait::CapabilityHandle;

        let span = Span {
            offset: 0x1000,
            length: 0x100,
        };
        let mut holds = Holds::new();
        let first = holds.open(CapabilityHandle::empty()).expect("session");
        let second = holds.open(CapabilityHandle::empty()).expect("session");
        assert_eq!(holds.lend(first, Slice::Beif, span, REGION), Ok(()));
        assert_eq!(
            holds.lend(second, Slice::Beif, span, REGION),
            Err(Refusal::Overlaps)
        );
        holds.close(first);
        assert!(holds.leases().is_empty());
        assert_eq!(holds.lend(second, Slice::Beif, span, REGION), Ok(()));
    }
}
