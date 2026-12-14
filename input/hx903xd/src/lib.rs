//! The TYHX capacitive sensors on the cover bus: HX9036 at 0x1b and HX9031AS at 0x28 on
//! `i2c@11d01000`, which the alias list calls `i2c1`. Both chips drive one interrupt line, pin 15 of
//! `pinctrl@10005000`, so an edge does not name a chip: every chip is read on each edge.
//! A chip is read only when its register layout is proven on this board. Until then the driver
//! refuses at start and touches no register.
#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_program::line::{Part, write};
use artery_program::{exit, kernel, require};

/// Exit status when a chip's register layout is not proven on this board.
pub const EXIT_UNPROVEN: i32 = 22;
/// Exit status of a build that has every layout proven but no probe path.
pub const EXIT_NO_PROBE: i32 = 23;

/// The register facts of one chip. A chip whose `Chip::layout` is `None` is refused at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub chip_id_register: u8,
    pub chip_id: u8,
    /// The status register. A set bit means the channel of that index reads near.
    pub status_register: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub name: &'static str,
    pub address: u8,
    /// The channels the device tree enables (`tyhx,channel-flag`), one bit each.
    pub channel_flag: u8,
    pub layout: Option<Layout>,
}

/// The chips in device tree order. Address and channel flag are measured in the readback DT.
pub const CHIPS: [Chip; 2] = [
    Chip {
        name: "hx9036",
        address: 0x1b,
        channel_flag: 0xff,
        layout: None,
    },
    Chip {
        name: "hx9031as",
        address: 0x28,
        channel_flag: 0x1f,
        layout: None,
    },
];

/// The channels whose near state changed between two status reads. `near` became near, `far` became far.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Edges {
    pub near: u8,
    pub far: u8,
}

/// The last near state of each channel of one chip.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tracker {
    near: u8,
}

impl Tracker {
    /// Compares a status byte with the last one. Bits outside the chip's channel flag are masked
    /// off first, so a stray bit never reports a channel the device tree does not enable.
    pub fn update(&mut self, status: u8, channel_flag: u8) -> Edges {
        let now = status & channel_flag;
        let edges = Edges {
            near: now & !self.near,
            far: self.near & !now,
        };
        self.near = now;
        edges
    }
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let mut refused = false;
    for chip in CHIPS.iter().filter(|chip| chip.layout.is_none()) {
        refused = true;
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"hx903xd: refusing "),
                Part::Text(chip.name.as_bytes()),
                Part::Text(b" at "),
                Part::Hex4(u16::from(chip.address)),
                Part::Text(b": register layout not proven on this board\n"),
            ],
        );
    }
    if refused {
        exit(&mut kernel, EXIT_UNPROVEN)
    }
    write(
        &mut kernel,
        console,
        &[Part::Text(b"hx903xd: this build has no probe path\n")],
    );
    exit(&mut kernel, EXIT_NO_PROBE)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shared line only says that one chip changed. A status read that repeats the last one
    // must not repeat its edge.
    #[test]
    fn a_channel_that_stays_near_across_reads_reports_one_near_edge() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.update(0b01, 0xff), Edges { near: 0b01, far: 0 });
        assert_eq!(tracker.update(0b01, 0xff), Edges::default());
    }

    // A channel that clears reports a far edge for itself, and no other channel moves.
    #[test]
    fn a_channel_that_clears_reports_a_far_edge_for_that_channel_only() {
        let mut tracker = Tracker::default();
        tracker.update(0b11, 0xff);
        assert_eq!(tracker.update(0b10, 0xff), Edges { near: 0, far: 0b01 });
    }

    // HX9031AS enables five channels. A set bit above them is not a channel of this chip.
    #[test]
    fn a_status_bit_outside_the_enabled_channels_reports_nothing() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.update(0xe0, 0x1f), Edges::default());
        assert_eq!(tracker.update(0xe0, 0x1f), Edges::default());
    }
}
