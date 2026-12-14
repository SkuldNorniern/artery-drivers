//! The power port. No step is proven on this unit yet, so every step is refused with the design-note
//! gap that blocks it. The register and SMC writes replace these bodies when their facts are measured.

use crate::lend::Span;
use crate::power::{Fault, Power};
use conninfraproto::{Slice, Step};

/// The design-note gap that blocks each step on this unit. A refusal names it.
pub const fn gap(step: Step) -> &'static str {
    match step {
        Step::Rails => "G-W4",
        Step::Dcxo | Step::TcxoSet => "G-W2",
        Step::PowerDomain | Step::Sip => "D-W4",
        Step::ADieCheck => "G-W7",
        Step::Lend => "B-1",
    }
}

pub struct Unproven;

impl Power for Unproven {
    fn apply(&mut self, step: Step) -> Result<(), Fault> {
        Err(Fault::Unproven(gap(step)))
    }

    fn revert(&mut self, _step: Step) {}
}

/// The EMI region `conninfrad` lends from. Its base is written by LK at boot, and the DT holds 0
/// (design note B-1), so no region is proven yet.
pub const EMI_REGION: Result<Span, &str> = Err("B-1");

/// Where a client's slice sits in the EMI region. Neither offset is measured on the unit yet.
pub fn slice_span(slice: Slice) -> Result<Span, &'static str> {
    match slice {
        Slice::Beif => Err("B-2"),
        Slice::Wfdma => Err("G-W5"),
    }
}

/// Derives a child capability of the EMI region for `span`. The kernel derive operation is not in the
/// ABI on this tree, so no child can be made yet.
pub fn derive(_span: Span) -> Result<(), &'static str> {
    Err("K-1")
}
