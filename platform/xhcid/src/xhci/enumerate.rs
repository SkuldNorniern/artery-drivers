//! Enumeration of one root port up to a device address. Each stage is entered only from the stage
//! before it, so an address can exist only for a port with an enabled slot, and a disconnect at any
//! stage returns the port to `Empty`.

/// The highest address a USB device can hold, from the USB 2 specification.
const MAX_ADDRESS: u8 = 127;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Empty,
    Connected { port: u8 },
    Resetting { port: u8 },
    Enabled { port: u8 },
    Slotted { port: u8, slot: u8 },
    Addressed { port: u8, slot: u8, address: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Connect { port: u8 },
    ResetStarted,
    ResetDone { enabled: bool },
    SlotEnabled { slot: u8 },
    Addressed { address: u8 },
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The event does not follow from the stage the port is in.
    OutOfOrder,
    /// The reset completed with the port not enabled.
    NotEnabled,
    /// A port, slot or address value the protocol does not allow.
    OutOfRange,
}

pub fn advance(stage: Stage, event: Event) -> Result<Stage, Fault> {
    use Event as E;
    use Stage as S;
    match (stage, event) {
        (_, E::Disconnect) => Ok(S::Empty),
        (S::Empty, E::Connect { port }) if port != 0 => Ok(S::Connected { port }),
        (S::Connected { port }, E::ResetStarted) => Ok(S::Resetting { port }),
        (S::Resetting { port }, E::ResetDone { enabled: true }) => Ok(S::Enabled { port }),
        (S::Resetting { .. }, E::ResetDone { enabled: false }) => Err(Fault::NotEnabled),
        (S::Enabled { port }, E::SlotEnabled { slot }) if slot != 0 => {
            Ok(S::Slotted { port, slot })
        }
        (S::Slotted { port, slot }, E::Addressed { address })
            if (1..=MAX_ADDRESS).contains(&address) =>
        {
            Ok(S::Addressed {
                port,
                slot,
                address,
            })
        }
        (S::Slotted { .. }, E::Addressed { .. }) => Err(Fault::OutOfRange),
        (S::Empty, E::Connect { .. }) => Err(Fault::OutOfRange),
        _ => Err(Fault::OutOfOrder),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALPHABET: [Event; 6] = [
        Event::Connect { port: 3 },
        Event::ResetStarted,
        Event::ResetDone { enabled: true },
        Event::SlotEnabled { slot: 1 },
        Event::Addressed { address: 2 },
        Event::Disconnect,
    ];

    fn path() -> [Event; 5] {
        [
            Event::Connect { port: 3 },
            Event::ResetStarted,
            Event::ResetDone { enabled: true },
            Event::SlotEnabled { slot: 1 },
            Event::Addressed { address: 2 },
        ]
    }

    /// Runs every event sequence of length up to `depth` and hands each reached stage to `check`.
    fn explore(depth: u32, stage: Stage, check: &mut impl FnMut(Stage, Event, Stage)) {
        if depth == 0 {
            return;
        }
        for event in ALPHABET {
            if let Ok(next) = advance(stage, event) {
                check(stage, event, next);
                explore(depth - 1, next, check);
            }
        }
    }

    #[test]
    fn an_address_is_reached_only_through_an_enabled_slot_on_the_same_port() {
        explore(5, Stage::Empty, &mut |previous, _, next| {
            if let Stage::Addressed { .. } = next {
                assert!(matches!(previous, Stage::Slotted { .. }));
            }
        });
        let mut stage = Stage::Empty;
        for event in path() {
            stage = advance(stage, event).unwrap();
        }
        assert_eq!(
            stage,
            Stage::Addressed {
                port: 3,
                slot: 1,
                address: 2
            }
        );
    }

    #[test]
    fn a_device_cannot_be_addressed_before_its_slot_is_enabled() {
        let enabled = Stage::Enabled { port: 3 };
        assert_eq!(
            advance(enabled, Event::Addressed { address: 2 }),
            Err(Fault::OutOfOrder)
        );
    }

    #[test]
    fn a_disconnect_at_any_stage_of_the_path_returns_the_port_to_empty() {
        let mut stage = Stage::Empty;
        for event in path() {
            assert_eq!(advance(stage, Event::Disconnect), Ok(Stage::Empty));
            stage = advance(stage, event).unwrap();
        }
    }

    #[test]
    fn a_reset_that_leaves_the_port_disabled_never_reaches_a_slot() {
        let resetting = Stage::Resetting { port: 3 };
        assert_eq!(
            advance(resetting, Event::ResetDone { enabled: false }),
            Err(Fault::NotEnabled)
        );
    }

    #[test]
    fn address_zero_and_addresses_above_127_are_refused() {
        let slotted = Stage::Slotted { port: 3, slot: 1 };
        assert_eq!(
            advance(slotted, Event::Addressed { address: 0 }),
            Err(Fault::OutOfRange)
        );
        assert_eq!(
            advance(slotted, Event::Addressed { address: 128 }),
            Err(Fault::OutOfRange)
        );
    }
}
