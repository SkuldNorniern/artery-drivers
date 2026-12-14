//! Register map of the MT6897 SPMI master. Offsets are read from the device before `MAP` becomes
//! `Some`. Until then the master refuses to start, so no register is written from a guessed offset.

/// The master's register offsets, read from the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Map {
    pub command: u32,
    pub status: u32,
}

pub const MAP: Option<Map> = None;

pub const UNVERIFIED_REASON: &str = "the SPMI register map is not verified on this board";
