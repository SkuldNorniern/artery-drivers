//! The capability registers of an xHCI controller, decoded into the offsets the driver uses. The
//! layout is the one xHCI 1.2 section 5.3 defines.

use crate::mmio::Registers;
use crate::refusal::Refusal;

/// Byte offsets from the window base.
const CAPLENGTH: u32 = 0x00;
const HCSPARAMS1: u32 = 0x04;
const DBOFF: u32 = 0x14;
const RTSOFF: u32 = 0x18;

/// The port register sets start 0x400 past the operational base and are 0x10 bytes each.
const PORT_BASE: u32 = 0x400;
const PORT_STRIDE: u32 = 0x10;
/// The first interrupter register set starts 0x20 past the runtime base.
const INTERRUPTER_BASE: u32 = 0x20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub operational: u32,
    pub runtime: u32,
    pub doorbell: u32,
    pub max_ports: u8,
    pub max_slots: u8,
}

impl Caps {
    /// Decodes the capability words. Every register the driver will touch must lie inside
    /// `window_bytes`, because the window is the only memory the driver is granted.
    pub fn decode(
        caplength: u32,
        hcsparams1: u32,
        dboff: u32,
        rtsoff: u32,
        window_bytes: u32,
    ) -> Result<Self, Refusal> {
        let caps = Self {
            operational: caplength & 0xff,
            runtime: rtsoff & !0x1f,
            doorbell: dboff & !0x3,
            max_ports: (hcsparams1 >> 24) as u8,
            max_slots: (hcsparams1 & 0xff) as u8,
        };
        let last_port_end = caps.operational + PORT_BASE + PORT_STRIDE * u32::from(caps.max_ports);
        let doorbells_end = caps.doorbell + 4 * (u32::from(caps.max_slots) + 1);
        let interrupter_end = caps.runtime + INTERRUPTER_BASE + 0x20;
        if caps.max_ports == 0
            || last_port_end > window_bytes
            || doorbells_end > window_bytes
            || interrupter_end > window_bytes
        {
            return Err(Refusal::WindowTooSmall);
        }
        Ok(caps)
    }

    /// Byte offset of the port register set for `port`, counted from 1 as the controller does.
    pub fn portsc(self, port: u8) -> Result<u32, Refusal> {
        if port == 0 || port > self.max_ports {
            return Err(Refusal::PortOutOfRange);
        }
        Ok(self.operational + PORT_BASE + PORT_STRIDE * u32::from(port - 1))
    }
}

/// Reads the capability block of the window and decodes it.
pub fn read<R: Registers>(window: &mut R, window_bytes: u32) -> Result<Caps, Refusal> {
    let mut word = |offset| window.get(offset).ok_or(Refusal::WindowRefused);
    let caplength = word(CAPLENGTH)?;
    let hcsparams1 = word(HCSPARAMS1)?;
    let dboff = word(DBOFF)?;
    let rtsoff = word(RTSOFF)?;
    Caps::decode(caplength, hcsparams1, dboff, rtsoff, window_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_refuse_a_doorbell_array_that_runs_past_the_declared_window() {
        // QEMU places the doorbells at 0x2000, past the 4 KiB window the tree declares.
        assert_eq!(
            Caps::decode(0x20, 0x0400_0020, 0x2000, 0x1000, 0x1000),
            Err(Refusal::WindowTooSmall)
        );
    }

    #[test]
    fn caps_accept_a_layout_that_fits_the_declared_window() {
        let caps = Caps::decode(0x20, 0x0400_0020, 0x0800, 0x0600, 0x1000).unwrap();
        assert_eq!(caps.operational, 0x20);
        assert_eq!(caps.max_ports, 4);
        assert_eq!(caps.max_slots, 32);
        assert_eq!(caps.portsc(1), Ok(0x420));
        assert_eq!(caps.portsc(4), Ok(0x450));
    }

    #[test]
    fn a_port_past_the_controller_count_is_refused_before_its_offset_is_formed() {
        let caps = Caps::decode(0x20, 0x0400_0020, 0x0800, 0x0600, 0x1000).unwrap();
        assert_eq!(caps.portsc(0), Err(Refusal::PortOutOfRange));
        assert_eq!(caps.portsc(5), Err(Refusal::PortOutOfRange));
    }
}
