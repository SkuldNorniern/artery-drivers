use crate::regs::{
    MI_COM_BUSY, MI_COM_DATA_MASK, MI_COM_FAILED, MI_COM_PHY_SHIFT, MI_COM_READ,
    MI_COM_REGISTER_SHIFT, MI_COM_WRITE,
};

pub const PHY_ADDRESS: u32 = 1;
pub const CONTROL: u32 = 0x00;
pub const STATUS: u32 = 0x01;
pub const ADVERTISE: u32 = 0x04;
pub const GIGABIT_CONTROL: u32 = 0x09;
pub const AUXILIARY_STATUS: u32 = 0x19;

pub const CONTROL_RESET: u16 = 1 << 15;
pub const CONTROL_AUTONEGOTIATE: u16 = 1 << 12;
pub const CONTROL_RESTART: u16 = 1 << 9;
pub const STATUS_LINK_UP: u16 = 1 << 2;
pub const ADVERTISE_ALL_COPPER: u16 = 0x01E1;
pub const ADVERTISE_GIGABIT: u16 = 0x0300;

const SPEED_MASK: u16 = 0x0700;
const FULL_DUPLEX_SPEEDS: [(u16, u32); 3] = [(0x0200, 10), (0x0500, 100), (0x0700, 1000)];
const HALF_DUPLEX_SPEEDS: [(u16, u32); 3] = [(0x0100, 10), (0x0300, 100), (0x0600, 1000)];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub up: bool,
    pub megabits: u32,
    pub full_duplex: bool,
}

pub const fn read_command(register: u32) -> u32 {
    MI_COM_READ | (PHY_ADDRESS << MI_COM_PHY_SHIFT) | (register << MI_COM_REGISTER_SHIFT)
}

pub const fn write_command(register: u32, value: u16) -> u32 {
    MI_COM_WRITE
        | (PHY_ADDRESS << MI_COM_PHY_SHIFT)
        | (register << MI_COM_REGISTER_SHIFT)
        | value as u32
}

pub const fn is_busy(word: u32) -> bool {
    word & MI_COM_BUSY != 0
}

pub const fn result(word: u32) -> Option<u16> {
    if word & MI_COM_FAILED != 0 {
        None
    } else {
        Some((word & MI_COM_DATA_MASK) as u16)
    }
}

pub fn link_of(status: u16, auxiliary: u16) -> Link {
    if status & STATUS_LINK_UP == 0 {
        return Link::default();
    }
    let speed = auxiliary & SPEED_MASK;
    let full = FULL_DUPLEX_SPEEDS.iter().find(|(code, _)| *code == speed);
    let half = HALF_DUPLEX_SPEEDS.iter().find(|(code, _)| *code == speed);
    match (full, half) {
        (Some((_, megabits)), _) => Link {
            up: true,
            megabits: *megabits,
            full_duplex: true,
        },
        (_, Some((_, megabits))) => Link {
            up: true,
            megabits: *megabits,
            full_duplex: false,
        },
        _ => Link::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_command_names_the_phy_and_the_register() {
        let word = read_command(AUXILIARY_STATUS);
        assert_eq!(word & MI_COM_READ, MI_COM_READ);
        assert_eq!((word >> MI_COM_PHY_SHIFT) & 0x1F, PHY_ADDRESS);
        assert_eq!((word >> MI_COM_REGISTER_SHIFT) & 0x1F, AUXILIARY_STATUS);
    }

    #[test]
    fn a_write_command_carries_its_value_in_the_low_half() {
        let word = write_command(CONTROL, 0x1200);
        assert_eq!(word & MI_COM_WRITE, MI_COM_WRITE);
        assert_eq!(word & MI_COM_DATA_MASK, 0x1200);
    }

    #[test]
    fn a_failed_management_read_has_no_value() {
        assert_eq!(result(MI_COM_FAILED | 0x1234), None);
        assert_eq!(result(0x1234), Some(0x1234));
        assert!(is_busy(MI_COM_BUSY));
    }

    #[test]
    fn link_follows_the_status_bit_and_decodes_speed_and_duplex() {
        assert_eq!(link_of(0, 0x0700), Link::default());
        assert_eq!(
            link_of(STATUS_LINK_UP, 0x0700),
            Link {
                up: true,
                megabits: 1000,
                full_duplex: true
            }
        );
        assert_eq!(
            link_of(STATUS_LINK_UP, 0x0300),
            Link {
                up: true,
                megabits: 100,
                full_duplex: false
            }
        );
        assert_eq!(link_of(STATUS_LINK_UP, 0x0000), Link::default());
    }
}
