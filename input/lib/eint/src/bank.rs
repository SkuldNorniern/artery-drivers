const FIELD_WIDTH: u32 = 4;
const CON_OFFSET: u64 = 0x00;
const DAT_OFFSET: u64 = 0x04;
const PUD_OFFSET: u64 = 0x08;
const WKUP_CON_BASE: u64 = 0x700;
const WKUP_MASK_BASE: u64 = 0x900;
const WKUP_PEND_BASE: u64 = 0xA00;

pub const FUNCTION_EINT: u32 = 0xF;
pub const TRIGGER_LOW_LEVEL: u32 = 0;
pub const TRIGGER_BOTH_EDGES: u32 = 4;
/// Pull values of the four-bit PUD field: none, pull-down and pull-up, as the vendor encodes them.
pub const PULL_NONE: u32 = 0;

pub trait Registers {
    fn get(&mut self, offset: u64) -> Option<u32>;
    fn put(&mut self, offset: u64, value: u32) -> bool;
}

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

pub const GPA1: Bank = Bank {
    pctl: 0x040,
    eint: 0x04,
    interrupt_base: 8,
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

    pub const fn pud(self) -> u64 {
        self.pctl + PUD_OFFSET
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

pub const fn with_pin_field(register: u32, pin: u8, value: u32) -> u32 {
    let shift = pin as u32 * FIELD_WIDTH;
    let mask = ((1u32 << FIELD_WIDTH) - 1) << shift;
    (register & !mask) | ((value << shift) & mask)
}

/// The electrical level of a pin, as its bank's data register reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

impl Level {
    pub const fn is_low(self) -> bool {
        matches!(self, Level::Low)
    }
}

pub const fn pin_level(data: u32, pin: u8) -> Level {
    if (data >> pin) & 1 == 0 {
        Level::Low
    } else {
        Level::High
    }
}

fn update(registers: &mut impl Registers, offset: u64, edit: impl FnOnce(u32) -> u32) -> bool {
    registers
        .get(offset)
        .is_some_and(|value| registers.put(offset, edit(value)))
}

pub fn level(registers: &mut impl Registers, bank: Bank, pin: u8) -> Option<Level> {
    registers.get(bank.dat()).map(|data| pin_level(data, pin))
}

pub fn clear_pending(registers: &mut impl Registers, bank: Bank, pin: u8) -> bool {
    registers.put(bank.wakeup_pend(), 1 << pin)
}

const FILTER_OFFSET: u64 = 0x800;

/// The raw words of one bank's EINT state, as the controller holds them. Each word covers every
/// pin of the bank, so a pin's state is its four-bit field, or its bit for the pending, mask and
/// data words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readback {
    pub con: u32,
    pub wakeup_con: u32,
    pub mask: u32,
    pub pend: u32,
    pub data: u32,
    pub filter: [u32; 2],
}

pub fn readback(registers: &mut impl Registers, bank: Bank) -> Option<Readback> {
    Some(Readback {
        con: registers.get(bank.con())?,
        wakeup_con: registers.get(bank.wakeup_con())?,
        mask: registers.get(bank.wakeup_mask())?,
        pend: registers.get(bank.wakeup_pend())?,
        data: registers.get(bank.dat())?,
        filter: [
            registers.get(FILTER_OFFSET)?,
            registers.get(FILTER_OFFSET + 4)?,
        ],
    })
}

/// Routes `pin` to its EINT function and arms it with `trigger`, a value of the pin's
/// four-bit field in the wakeup control register. The pending bit is cleared before the
/// mask opens, so a level that was already active does not raise a stale interrupt.
pub fn arm(registers: &mut impl Registers, bank: Bank, pin: u8, trigger: u32) -> bool {
    update(registers, bank.con(), |value| {
        with_pin_field(value, pin, FUNCTION_EINT)
    }) && update(registers, bank.wakeup_con(), |value| {
        with_pin_field(value, pin, trigger)
    }) && clear_pending(registers, bank, pin)
        && update(registers, bank.wakeup_mask(), |value| value & !(1 << pin))
}

/// Sets the pull of `pin`, leaving the other pins' fields of the bank's PUD register as they are.
pub fn set_pull(registers: &mut impl Registers, bank: Bank, pin: u8, pull: u32) -> bool {
    update(registers, bank.pud(), |value| {
        with_pin_field(value, pin, pull)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_pin_field_replaces_its_own_nibble_and_keeps_its_neighbours() {
        assert_eq!(with_pin_field(0xFFFF_FFFF, 6, 0x4), 0xF4FF_FFFF);
        assert_eq!(with_pin_field(0x0000_0000, 0, 0xF), 0x0000_000F);
    }

    #[test]
    fn a_bank_wakeup_registers_sit_at_its_eint_offset_from_their_base() {
        assert_eq!(GPA2.con(), 0x060);
        assert_eq!(GPA2.dat(), 0x064);
        assert_eq!(GPA2.wakeup_con(), 0x708);
        assert_eq!(GPA2.wakeup_mask(), 0x908);
        assert_eq!(GPA2.wakeup_pend(), 0xA08);
        assert_eq!(GPA1.wakeup_con(), 0x704);
    }

    // The PUD field of a pin is its own nibble in the bank's PUD register, eight pins to a word.
    // Setting pull none on pin 0 must not change the pull of pin 1 next to it.
    #[test]
    fn setting_a_pull_writes_only_its_own_nibble_of_the_pud_register() {
        struct Bus(BTreeMap<u64, u32>);
        impl Registers for Bus {
            fn get(&mut self, offset: u64) -> Option<u32> {
                Some(*self.0.get(&offset).unwrap_or(&0x0000_0010))
            }
            fn put(&mut self, offset: u64, value: u32) -> bool {
                self.0.insert(offset, value);
                true
            }
        }
        assert_eq!(GPA1.pud(), 0x048);
        let mut bus = Bus(BTreeMap::new());
        assert!(set_pull(&mut bus, GPA1, 0, PULL_NONE));
        assert_eq!(bus.0[&GPA1.pud()], 0x0000_0010);
    }

    #[test]
    fn a_pin_reads_low_only_while_its_own_bit_is_clear() {
        assert_eq!(pin_level(0, 4), Level::Low);
        assert_eq!(pin_level(1 << 4, 4), Level::High);
        assert_eq!(pin_level(1 << 3, 4), Level::Low);
    }

    #[test]
    fn arming_a_pin_writes_its_function_trigger_pending_bit_and_unmask_in_its_own_field() {
        struct Bus(BTreeMap<u64, u32>);
        impl Registers for Bus {
            fn get(&mut self, offset: u64) -> Option<u32> {
                Some(*self.0.get(&offset).unwrap_or(&0xFFFF_FFFF))
            }
            fn put(&mut self, offset: u64, value: u32) -> bool {
                self.0.insert(offset, value);
                true
            }
        }
        let mut bus = Bus(BTreeMap::new());
        assert!(arm(&mut bus, GPA1, 0, TRIGGER_LOW_LEVEL));
        assert_eq!(bus.0[&GPA1.con()], 0xFFFF_FFFF);
        assert_eq!(bus.0[&GPA1.wakeup_con()], 0xFFFF_FFF0);
        assert_eq!(bus.0[&GPA1.wakeup_pend()], 1);
        assert_eq!(bus.0[&GPA1.wakeup_mask()], 0xFFFF_FFFE);
    }
}
