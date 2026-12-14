//! The pin requests the keyboard path makes once the UART is proven. Each names a pin by its device
//! tree name, and `pinctrld` answers it. A pin whose drive level is not proven is not requested:
//! the power enable and the transmit enable are not driven.

use pinproto::Op;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub op: Op,
    pub pin: &'static str,
    pub value: u8,
}

/// The mux mode that selects the UART function of the receive and transmit pins. The buntOS MT6897
/// pin table names URXD3 and UTXD3 at function two of GPIO180 and GPIO181, the same mode the device
/// tree selects, and the board has not confirmed it yet.
pub const UART_MODE: u8 = 2;

pub const SETUP: &[Step] = &[
    Step {
        op: Op::Mode,
        pin: "GPIO180",
        value: UART_MODE,
    },
    Step {
        op: Op::Mode,
        pin: "GPIO181",
        value: UART_MODE,
    },
    Step {
        op: Op::Direction,
        pin: "GPIO26",
        value: 0,
    },
    Step {
        op: Op::Direction,
        pin: "GPIO40",
        value: 0,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use pinproto::{MAX_REQUEST_BYTES, Request};

    #[test]
    fn the_setup_never_drives_the_power_enable_or_the_transmit_enable() {
        assert!(
            SETUP
                .iter()
                .all(|step| step.pin != "GPIO61" && step.pin != "GPIO71")
        );
    }

    #[test]
    fn every_setup_step_is_a_request_the_wire_format_carries() {
        for step in SETUP {
            let mut out = [0u8; MAX_REQUEST_BYTES];
            let request = Request {
                op: step.op,
                pin: step.pin.as_bytes(),
                value: step.value,
            };
            assert!(request.encode(&mut out).is_some(), "{}", step.pin);
        }
    }

    #[test]
    fn the_uart_pins_are_selected_by_the_uart_mode_and_nothing_else_is() {
        let uart: Vec<&str> = SETUP
            .iter()
            .filter(|step| step.op == Op::Mode)
            .map(|step| step.pin)
            .collect();
        assert_eq!(uart, ["GPIO180", "GPIO181"]);
    }
}
