/// The register blocks of the MT6897 pin controller, in the order the device tree lists them in
/// `reg`. A field names the block its word sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Base,
    Rt,
    Rm,
    Bl,
    Bm,
    Br,
    Lb,
    Lt,
    Tm,
    Tl,
}

impl Block {
    /// The physical base of the block, as the device tree gives it.
    pub const fn base(self) -> u64 {
        match self {
            Self::Base => 0x1000_5000,
            Self::Rt => 0x11B2_0000,
            Self::Rm => 0x11C0_0000,
            Self::Bl => 0x11D3_0000,
            Self::Bm => 0x11D4_0000,
            Self::Br => 0x11D5_0000,
            Self::Lb => 0x11EA_0000,
            Self::Lt => 0x11EB_0000,
            Self::Tm => 0x11F2_0000,
            Self::Tl => 0x11F3_0000,
        }
    }
}

/// One bit field of a pin controller register: the word at `offset` within `block`, starting at
/// `bit` and `width` bits wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub block: Block,
    pub offset: u32,
    pub bit: u8,
    pub width: u8,
}

impl Field {
    /// The largest value the field holds, or `None` when the field does not fit in its word.
    pub const fn max_value(self) -> Option<u32> {
        if self.width == 0 || self.width > 16 || self.bit as u32 + self.width as u32 > 32 {
            return None;
        }
        Some((1u32 << self.width) - 1)
    }
}

/// The pull fields of a pin: one bit or field that enables the pull up and one for the pull down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PullFacts {
    pub up: Field,
    pub down: Field,
}

/// The register facts of one pin. A field is `None` until its offset, bit and width are proven on
/// the board, and the service refuses any operation on a field that is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PinFacts {
    pub mode: Option<Field>,
    pub direction: Option<Field>,
    pub input: Option<Field>,
    pub output: Option<Field>,
    pub pull: Option<PullFacts>,
}

/// A pin of the controller, named the way the device tree names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub number: u16,
    pub name: &'static str,
    pub facts: PinFacts,
}

/// The pins the keyboard path uses. Every field is unproven, so every operation is refused until
/// the facts are recorded in the MT6897 pin facts note and verified on the board.
pub const PINS: &[Pin] = &[
    unproven(26, "GPIO26"),
    unproven(40, "GPIO40"),
    unproven(61, "GPIO61"),
    unproven(71, "GPIO71"),
    unproven(180, "GPIO180"),
    unproven(181, "GPIO181"),
];

const fn unproven(number: u16, name: &'static str) -> Pin {
    Pin {
        number,
        name,
        facts: PinFacts {
            mode: None,
            direction: None,
            input: None,
            output: None,
            pull: None,
        },
    }
}

/// The pin a device tree name names, or `None` when the table has no such pin.
pub fn find<'a>(pins: &'a [Pin], name: &[u8]) -> Option<&'a Pin> {
    pins.iter().find(|pin| pin.name.as_bytes() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_pins_are_named_as_the_device_tree_names_them() {
        assert_eq!(find(PINS, b"GPIO180").map(|pin| pin.number), Some(180));
        assert_eq!(find(PINS, b"GPIO26").map(|pin| pin.number), Some(26));
        assert_eq!(find(PINS, b"GPIO2"), None);
    }

    #[test]
    fn a_field_past_its_word_has_no_value_range() {
        let field = Field {
            block: Block::Base,
            offset: 0,
            bit: 30,
            width: 4,
        };
        assert_eq!(field.max_value(), None);
        let field = Field { bit: 28, ..field };
        assert_eq!(field.max_value(), Some(15));
    }

    #[test]
    fn no_pin_ships_with_a_proven_field() {
        assert!(PINS.iter().all(|pin| pin.facts == PinFacts::default()));
    }
}
