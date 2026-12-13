//! Decoding of the MT6375 and TCPC register values. Each function takes the raw bytes of one
//! register and returns what the bits mean, with nothing read from the bus here.

/// Chip identity: the vendor nibble of the chip register must be this value.
pub const VENDOR_NIBBLE: u8 = 0x7;
/// TCPC vendor and product IDs, which the TCPC identity registers 0x00 and 0x02 hold.
pub const TCPC_VENDOR_ID: u16 = 0x29cf;
pub const TCPC_PRODUCT_ID: u16 = 0x6375;
/// Volts of the VBUS reading per count, and the ten bits the reading uses.
const VBUS_MV_PER_COUNT: u32 = 25;
const VBUS_MASK: u16 = 0x3ff;

/// Revision of the chip when the vendor nibble matches, `None` for any other chip.
pub fn chip_revision(raw: u8) -> Option<u8> {
    (raw >> 4 == VENDOR_NIBBLE).then_some(raw & 0x0f)
}

pub fn is_tcpc(vendor: u16, product: u16) -> bool {
    vendor == TCPC_VENDOR_ID && product == TCPC_PRODUCT_ID
}

/// The two 2-bit state fields of the CC status register, CC1 in bits 1..0 and CC2 in bits 3..2.
/// The values are the TCPCI states, nonzero for any attached partner.
pub fn cc_pair(status: u8) -> (u8, u8) {
    (status & 0x03, (status >> 2) & 0x03)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachment {
    None,
    /// The partner is on CC1, so the cable is plugged in its normal orientation.
    Normal,
    /// The partner is on CC2, so the cable is plugged in flipped.
    Flipped,
    /// Both wires are occupied, which is an accessory or a fault, not a plain cable.
    Both,
}

pub fn attachment(cc1: u8, cc2: u8) -> Attachment {
    match (cc1 != 0, cc2 != 0) {
        (false, false) => Attachment::None,
        (true, false) => Attachment::Normal,
        (false, true) => Attachment::Flipped,
        (true, true) => Attachment::Both,
    }
}

/// VBUS in millivolts from the VBUS_VOLTAGE register, which is little endian at 25 mV a count.
pub fn vbus_mv(raw: u16) -> u32 {
    u32::from(raw & VBUS_MASK) * VBUS_MV_PER_COUNT
}

/// The charger input-present bit of the power ready status field.
pub fn power_ready(raw: u8) -> bool {
    raw & 0x01 != 0
}

/// The charger IC state, bits 3..0 of its status field. The meanings of the values are not
/// decoded yet, so the caller reports the number.
pub fn ic_state(raw: u8) -> u8 {
    raw & 0x0f
}

/// The BC1.2 port type, bits 3..0 of its status field. The meanings of the values are not decoded.
pub fn port_type(raw: u8) -> u8 {
    raw & 0x0f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vbus_keeps_ten_bits_at_twenty_five_millivolts_a_count() {
        assert_eq!(vbus_mv(0x0000), 0);
        assert_eq!(vbus_mv(0x0100), 6400);
        assert_eq!(vbus_mv(0x8000 | 0x0100), 6400);
        assert_eq!(vbus_mv(0x03ff), 25575);
    }

    #[test]
    fn chip_revision_reads_the_low_nibble_only_for_the_mt6375_vendor() {
        assert_eq!(chip_revision(0x73), Some(3));
        assert_eq!(chip_revision(0x63), None);
        assert_eq!(chip_revision(0x83), None);
    }

    #[test]
    fn tcpc_identity_needs_both_the_vendor_and_the_product_id() {
        assert!(is_tcpc(0x29cf, 0x6375));
        assert!(!is_tcpc(0x29cf, 0x6370));
        assert!(!is_tcpc(0x1234, 0x6375));
    }

    #[test]
    fn each_cc_wire_takes_its_own_two_bits_of_the_status() {
        assert_eq!(cc_pair(0b0000_0001), (1, 0));
        assert_eq!(cc_pair(0b0000_0100), (0, 1));
        assert_eq!(cc_pair(0b0000_1110), (2, 3));
        assert_eq!(cc_pair(0b0011_0000), (0, 0));
    }

    #[test]
    fn one_connected_wire_gives_the_orientation_of_the_cable() {
        assert_eq!(attachment(1, 0), Attachment::Normal);
        assert_eq!(attachment(0, 2), Attachment::Flipped);
        assert_eq!(attachment(0, 0), Attachment::None);
        assert_eq!(attachment(1, 1), Attachment::Both);
    }
}
