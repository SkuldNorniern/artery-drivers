use artery_abi::input::{
    INPUT_PAGE_ARTERY_VENDOR, INPUT_PAGE_CONSUMER, INPUT_PAGE_GENERIC_DESKTOP,
};

pub const KEY_COUNT: usize = 4;

const FIELD_WIDTH: u32 = 4;
const FUNCTION_EINT: u32 = 0xF;
const TRIGGER_BOTH_EDGES: u32 = 4;
const FIRST_PINCTRL_SPI: u32 = 36;

const CON_OFFSET: u64 = 0x00;
const DAT_OFFSET: u64 = 0x04;
const WKUP_CON_BASE: u64 = 0x700;
const WKUP_MASK_BASE: u64 = 0x900;
const WKUP_PEND_BASE: u64 = 0xA00;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bank {
    pub pctl: u64,
    pub eint: u64,
    pub interrupt_base: u8,
}

pub const GPA0: Bank = Bank {
    pctl: 0x020,
    eint: 0x00,
    interrupt_base: 0,
};

pub const GPA2: Bank = Bank {
    pctl: 0x060,
    eint: 0x08,
    interrupt_base: 16,
};

impl Bank {
    pub const fn con(self) -> u64 {
        self.pctl + CON_OFFSET
    }

    pub const fn dat(self) -> u64 {
        self.pctl + DAT_OFFSET
    }

    pub const fn wakeup_con(self) -> u64 {
        WKUP_CON_BASE + self.eint
    }

    pub const fn wakeup_mask(self) -> u64 {
        WKUP_MASK_BASE + self.eint
    }

    pub const fn wakeup_pend(self) -> u64 {
        WKUP_PEND_BASE + self.eint
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    pub bank: Bank,
    pub pin: u8,
    pub page: u16,
    pub usage: u16,
}

impl Key {
    pub const fn interrupt_index(self) -> u8 {
        self.bank.interrupt_base + self.pin
    }
}

pub const KEYS: [Key; KEY_COUNT] = [
    Key {
        name: "WINK",
        bank: GPA0,
        pin: 6,
        page: INPUT_PAGE_ARTERY_VENDOR,
        usage: 0x01,
    },
    Key {
        name: "VOLDOWN",
        bank: GPA0,
        pin: 4,
        page: INPUT_PAGE_CONSUMER,
        usage: 0xEA,
    },
    Key {
        name: "VOLUP",
        bank: GPA0,
        pin: 3,
        page: INPUT_PAGE_CONSUMER,
        usage: 0xE9,
    },
    Key {
        name: "POWER",
        bank: GPA2,
        pin: 4,
        page: INPUT_PAGE_GENERIC_DESKTOP,
        usage: 0x81,
    },
];

pub const fn pinctrl_spi(interrupt_index: u8) -> u32 {
    FIRST_PINCTRL_SPI + interrupt_index as u32
}

pub const fn with_pin_field(register: u32, pin: u8, value: u32) -> u32 {
    let shift = pin as u32 * FIELD_WIDTH;
    let mask = ((1u32 << FIELD_WIDTH) - 1) << shift;
    (register & !mask) | ((value << shift) & mask)
}

pub const fn both_edges_trigger(register: u32, pin: u8) -> u32 {
    with_pin_field(register, pin, TRIGGER_BOTH_EDGES)
}

pub const fn eint_function(register: u32, pin: u8) -> u32 {
    with_pin_field(register, pin, FUNCTION_EINT)
}

pub const fn is_pressed(data: u32, pin: u8) -> bool {
    (data >> pin) & 1 == 0
}

pub fn report(state: &mut bool, pressed: bool) -> bool {
    let changed = *state != pressed;
    *state = pressed;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use artery_abi::input_source::key_codespace;

    #[test]
    fn a_pin_field_replaces_its_own_nibble_and_keeps_its_neighbours() {
        assert_eq!(with_pin_field(0xFFFF_FFFF, 6, 0x4), 0xF4FF_FFFF);
        assert_eq!(with_pin_field(0x0000_0000, 0, 0xF), 0x0000_000F);
    }

    #[test]
    fn a_key_pin_is_armed_for_both_edges_and_the_eint_function_in_its_own_nibble() {
        assert_eq!(both_edges_trigger(0, 6), 0x0400_0000);
        assert_eq!(eint_function(0, 4), 0x000F_0000);
    }

    #[test]
    fn the_gpa2_bank_wakeup_registers_sit_at_its_eint_offset_from_0x700() {
        assert_eq!(GPA2.con(), 0x060);
        assert_eq!(GPA2.dat(), 0x064);
        assert_eq!(GPA2.wakeup_con(), 0x708);
        assert_eq!(GPA2.wakeup_mask(), 0x908);
        assert_eq!(GPA2.wakeup_pend(), 0xA08);
    }

    #[test]
    fn an_active_low_key_reads_pressed_only_while_its_own_pin_is_low() {
        assert!(is_pressed(0, 4));
        assert!(!is_pressed(1 << 4, 4));
        assert!(is_pressed(1 << 3, 4));
    }

    #[test]
    fn a_key_reports_only_when_its_level_changes() {
        let mut state = false;
        let reports: [bool; 4] =
            [true, true, false, false].map(|pressed| report(&mut state, pressed));
        assert_eq!(reports, [true, false, true, false]);
    }

    #[test]
    fn each_key_interrupt_is_its_pins_slot_in_the_pinctrl_list_and_names_the_spi_the_tree_gives() {
        let spis: [u32; KEY_COUNT] = KEYS.map(|key| pinctrl_spi(key.interrupt_index()));
        assert_eq!(spis, [42, 40, 39, 56]);
    }

    #[test]
    fn every_key_usage_is_accepted_by_the_input_source_codespaces() {
        for key in KEYS {
            assert!(key_codespace(key.page, key.usage).is_some(), "{}", key.name);
        }
    }
}
