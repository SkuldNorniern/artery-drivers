//! The register map of the MT6897 SPMI master. Nothing here is verified on the board yet: the
//! offsets are read from the device before `MAP` becomes `Some`. Until then the master refuses to
//! start, so no register is written from a guessed offset.

/// The master's register offsets, once they are read on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Map {
    pub command: u32,
    pub status: u32,
}

pub const MAP: Option<Map> = None;

pub const UNVERIFIED_REASON: &str = "the SPMI register map is not verified on this board";
