//! The power port. No step is proven on this unit yet, so every step is refused with the design-note
//! gap that blocks it. The register and SMC writes replace these bodies when their facts are measured.

use crate::power::{Fault, Power};
use conninfraproto::Step;

/// The design-note gap that blocks each step on this unit. A refusal names it.
pub const fn gap(step: Step) -> &'static str {
    match step {
        Step::Rails => "G-W4",
        Step::Dcxo | Step::TcxoSet => "G-W2",
        Step::PowerDomain | Step::Sip => "D-W4",
        Step::ADieCheck => "G-W7",
    }
}

pub struct Unproven;

impl Power for Unproven {
    fn apply(&mut self, step: Step) -> Result<(), Fault> {
        Err(Fault::Unproven(gap(step)))
    }

    fn revert(&mut self, _step: Step) {}
}
