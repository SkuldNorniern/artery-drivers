use artery_abi::input::{
    INPUT_PAGE_ARTERY_VENDOR, INPUT_PAGE_CONSUMER, INPUT_PAGE_GENERIC_DESKTOP,
};
use eint::bank::{Bank, GPA0, GPA2};

pub const KEY_COUNT: usize = 4;

const FIRST_PINCTRL_SPI: u32 = 36;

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
    fn each_key_interrupt_is_its_pins_slot_in_the_pinctrl_list_and_names_the_spi_the_tree_gives() {
        let spis: [u32; KEY_COUNT] = KEYS.map(|key| pinctrl_spi(key.interrupt_index()));
        assert_eq!(spis, [42, 40, 39, 56]);
    }

    #[test]
    fn a_key_reports_only_when_its_level_changes() {
        let mut state = false;
        let reports: [bool; 4] =
            [true, true, false, false].map(|pressed| report(&mut state, pressed));
        assert_eq!(reports, [true, false, true, false]);
    }

    #[test]
    fn the_volume_gpios_report_the_consumer_volume_usages_on_their_own_pins() {
        let of = |name: &str| {
            let key = KEYS
                .iter()
                .find(|key| key.name == name)
                .unwrap_or_else(|| panic!("{name} is in the table"));
            (key.bank, key.pin, key.page, key.usage)
        };
        assert_eq!(of("VOLUP"), (GPA0, 3, INPUT_PAGE_CONSUMER, 0xE9));
        assert_eq!(of("VOLDOWN"), (GPA0, 4, INPUT_PAGE_CONSUMER, 0xEA));
    }

    #[test]
    fn every_key_usage_is_accepted_by_the_input_source_codespaces() {
        for key in KEYS {
            assert!(key_codespace(key.page, key.usage).is_some(), "{}", key.name);
        }
    }
}
