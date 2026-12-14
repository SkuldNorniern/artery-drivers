//! The BEIF ring: the Bluetooth shared-memory transport in the conninfra EMI.
//!
//! Invariant: no BEIF address is read or written until the EMI base and the ring offset are both
//! proven on the device. A fact that is not proven names the design-note gap that blocks it, so a
//! refusal says which measurement is missing.

/// A value the design note has measured on the device, or has not yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact<T> {
    Proven(T),
    Unproven(&'static str),
}

/// The base of the conninfra EMI. LK fills `emi-addr` of `consys@18000000` at boot; the DT holds 0.
pub const EMI_BASE: Fact<u64> = Fact::Unproven("B-1");

/// Offset of the BEIF ring from the EMI base. The buntos note gives 0xBA0000 with 32 KiB; neither has
/// been read from this unit, and the head and tail word layout is not known.
pub const RING_OFFSET: Fact<u64> = Fact::Unproven("B-2");

/// Address of the BEIF ring, once both facts are proven.
pub fn attach() -> Result<u64, &'static str> {
    match (EMI_BASE, RING_OFFSET) {
        (Fact::Proven(base), Fact::Proven(offset)) => Ok(base.wrapping_add(offset)),
        (Fact::Unproven(gap), _) | (_, Fact::Unproven(gap)) => Err(gap),
    }
}
