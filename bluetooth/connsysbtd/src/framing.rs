//! H4 framing of HCI packets carried on the BEIF ring.
//!
//! Invariant: one packet is an indicator byte, then the header and body the Bluetooth Core
//! Specification defines for that type. The declared length must match the bytes that follow. A
//! short packet is refused, never padded, and a chip may only send events and ACL data.

use hciport::message::Kind;

const INDICATOR_COMMAND: u8 = 0x01;
const INDICATOR_ACL: u8 = 0x02;
const INDICATOR_EVENT: u8 = 0x04;

/// Which side wrote the packet. A command comes from the host and an event from the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    HostToChip,
    ChipToHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    pub kind: Kind,
    /// The bytes after the indicator, header included.
    pub body: &'a [u8],
}

/// Splits one complete packet off the front of `bytes`. Returns the packet and the number of bytes it
/// used, so the caller can split the next one. `None` when the front is not a whole packet of an
/// allowed type for `direction`.
pub fn split(direction: Direction, bytes: &[u8]) -> Option<(Packet<'_>, usize)> {
    let (kind, total) = match (*bytes.first()?, direction) {
        (INDICATOR_COMMAND, Direction::HostToChip) => {
            (Kind::Command, 4 + usize::from(*bytes.get(3)?))
        }
        (INDICATOR_EVENT, Direction::ChipToHost) => (Kind::Event, 3 + usize::from(*bytes.get(2)?)),
        (INDICATOR_ACL, _) => {
            let length = bytes.get(3..5)?;
            (
                Kind::Acl,
                5 + usize::from(u16::from_le_bytes([length[0], length[1]])),
            )
        }
        _ => return None,
    };
    let body = bytes.get(1..total)?;
    Some((Packet { kind, body }, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rule: an event is cut at its declared length, so the bytes after it belong to the next packet.
    #[test]
    fn event_is_cut_at_its_declared_length() {
        let stream = [0x04, 0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00, 0x0E];
        let (packet, used) = split(Direction::ChipToHost, &stream).expect("whole event");
        assert_eq!(packet.kind, Kind::Event);
        assert_eq!(packet.body, &[0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00]);
        assert_eq!(used, 7);
    }

    // Rule: an ACL packet whose length field runs past the received bytes is refused, not truncated.
    // A truncated ACL would hand the stack a body shorter than its header claims.
    #[test]
    fn short_acl_body_is_refused() {
        let stream = [0x02, 0x01, 0x20, 0x05, 0x00, 0xAA];
        assert_eq!(split(Direction::HostToChip, &stream), None);
    }

    // Rule: the chip never sends a command. A command arriving from the chip side is a fault, so it
    // is refused rather than relayed to the host as if it were an event.
    #[test]
    fn command_from_the_chip_is_refused() {
        let stream = [0x01, 0x03, 0x0C, 0x00];
        assert_eq!(split(Direction::ChipToHost, &stream), None);
    }

    // Rule: an indicator outside command, ACL and event (such as SCO, 0x03) is refused, since the
    // host stack has no kind for it.
    #[test]
    fn sco_indicator_is_refused() {
        let stream = [0x03, 0x01, 0x00, 0x00];
        assert_eq!(split(Direction::ChipToHost, &stream), None);
    }
}
