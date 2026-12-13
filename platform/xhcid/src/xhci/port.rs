//! Port status and control, xHCI 1.2 section 5.4.8. Status bits are read as they are. The change
//! bits are write-one-to-clear, so a clear writes only those bits and never the enable or reset
//! bits, because writing a one to `PED` disables the port.

const CCS: u32 = 1 << 0;
const PED: u32 = 1 << 1;
const PR: u32 = 1 << 4;
const PLS_SHIFT: u32 = 5;
const PP: u32 = 1 << 9;
const SPEED_SHIFT: u32 = 10;
const CSC: u32 = 1 << 17;
const PEC: u32 = 1 << 18;
const PRC: u32 = 1 << 21;

/// The change bits: connect status, enable, warm reset, over-current, reset, link state and config
/// error. All are write-one-to-clear.
const CHANGE_MASK: u32 = 0x00fe_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Full,
    Low,
    High,
    Super,
    Other(u8),
}

impl Speed {
    /// The `Port Speed` encodings the xHCI defines for the speed IDs of USB 2 and USB 3.
    const fn from_field(field: u8) -> Self {
        match field {
            1 => Self::Full,
            2 => Self::Low,
            3 => Self::High,
            4 => Self::Super,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
    pub connect: bool,
    pub enable: bool,
    pub reset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub connected: bool,
    pub enabled: bool,
    pub powered: bool,
    pub resetting: bool,
    pub link_state: u8,
    pub speed: Speed,
    pub changes: Changes,
}

pub fn decode(portsc: u32) -> Port {
    Port {
        connected: portsc & CCS != 0,
        enabled: portsc & PED != 0,
        powered: portsc & PP != 0,
        resetting: portsc & PR != 0,
        link_state: ((portsc >> PLS_SHIFT) & 0xf) as u8,
        speed: Speed::from_field(((portsc >> SPEED_SHIFT) & 0xf) as u8),
        changes: Changes {
            connect: portsc & CSC != 0,
            enable: portsc & PEC != 0,
            reset: portsc & PRC != 0,
        },
    }
}

/// The value that clears every change bit set in `portsc` and nothing else.
pub const fn clear_changes(portsc: u32) -> u32 {
    portsc & CHANGE_MASK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connected_port_that_is_not_enabled_reports_no_enable() {
        let port = decode(CCS | PP);
        assert!(port.connected && port.powered);
        assert!(!port.enabled);
    }

    #[test]
    fn change_bits_are_reported_apart_from_the_live_status() {
        let port = decode(CSC);
        assert!(!port.connected);
        assert!(port.changes.connect && !port.changes.reset);
    }

    #[test]
    fn the_speed_field_decodes_to_the_speed_the_spec_names() {
        assert_eq!(decode(3 << SPEED_SHIFT).speed, Speed::High);
        assert_eq!(decode(4 << SPEED_SHIFT).speed, Speed::Super);
        assert_eq!(decode(9 << SPEED_SHIFT).speed, Speed::Other(9));
    }

    #[test]
    fn clearing_changes_never_writes_the_enable_or_reset_bits() {
        let relevant = [CCS, PED, PR, PP, CSC, PEC, PRC];
        for combination in 0u32..(1 << relevant.len()) {
            let portsc = relevant
                .iter()
                .enumerate()
                .filter(|(bit, _)| combination & (1 << bit) != 0)
                .fold(0, |acc, (_, mask)| acc | mask);
            let clear = clear_changes(portsc);
            assert_eq!(clear & (PED | PR | PP | CCS), 0);
            assert_eq!(clear, portsc & (CSC | PEC | PRC));
        }
    }
}
