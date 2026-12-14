//! Registration of the Wi-Fi link with netd.
//!
//! A link is registered only once a join has been seen to carry traffic on the device, because netd's
//! interface state (carrier, MAC, MTU) is taken from the join. No join is proven on this unit yet, so
//! the registration is refused and names the design-note gap that blocks it.

/// The gap the registration waits on: a join on the device carries traffic (test H-U12).
pub const LINK_GAP: &str = "H-U12";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub gap: &'static str,
}

/// Registers the link with netd. Refused until the join gap closes.
pub fn register() -> Result<(), Refusal> {
    Err(Refusal { gap: LINK_GAP })
}
