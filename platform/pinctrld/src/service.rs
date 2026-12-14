use pinproto::{Op, Reply, Request, Status, decode};

use crate::pins::{Block, Field, Pin, find};

/// The number of client badges the badge space holds. The kernel stamps a client's endpoint with
/// its manifest `badge=N` plus one, so every badge a client can carry lies in `1..=CLIENT_BADGES`.
pub const CLIENT_BADGES: u64 = 16;

/// A client and the pins its grant covers, keyed by the badge the kernel stamps on its endpoint. A
/// pin outside `pins` is refused even when its facts are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Client {
    pub badge: u64,
    pub pins: &'static [&'static str],
}

/// The clients pinctrld knows. A badge with no entry, and the zero badge, are refused as
/// `ClientUnknown`.
pub const CLIENTS: &[Client] = &[KEYBOARD, DISPLAY];

/// The keyboard driver, `tnkbdd`. Its manifest `badge=3` makes the kernel stamp badge 4. Its pins
/// are the UART pair and two direction pins.
const KEYBOARD_BADGE: u64 = 4;
const KEYBOARD: Client = Client {
    badge: KEYBOARD_BADGE,
    pins: &["GPIO26", "GPIO40", "GPIO180", "GPIO181"],
};

/// The display driver, `mtkdispd`. Its manifest `badge=4` makes the kernel stamp badge 5. Its pins
/// are the panel reset, the 1.8 V and LED switches, the two bias enables and the strap.
const DISPLAY_BADGE: u64 = 5;
const DISPLAY: Client = Client {
    badge: DISPLAY_BADGE,
    pins: &[
        "GPIO41", "GPIO63", "GPIO64", "GPIO184", "GPIO186", "GPIO187",
    ],
};

/// The register access pinctrld has been granted. A word is read and written whole, as the
/// register windows are 32-bit registers.
pub trait Window {
    fn read(&mut self, block: Block, offset: u32) -> Option<u32>;
    fn write(&mut self, block: Block, offset: u32, value: u32) -> bool;
}

/// Decides one request from one endpoint. `granted` lists the register blocks the window covers.
/// No field is touched unless its facts are known, its block is granted and the client's grant
/// covers the pin.
pub fn answer(
    pins: &[Pin],
    clients: &[Client],
    granted: &[Block],
    badge: u64,
    bytes: &[u8],
    window: &mut impl Window,
) -> Reply {
    let refuse = |status| Reply { status, value: 0 };
    let Some(client) = clients.iter().find(|client| client.badge == badge) else {
        return refuse(Status::ClientUnknown);
    };
    let Some(request) = decode(bytes) else {
        return refuse(Status::Malformed);
    };
    let Some(pin) = find(pins, request.pin) else {
        return refuse(Status::UnknownPin);
    };
    if !client
        .pins
        .iter()
        .any(|name| name.as_bytes() == pin.name.as_bytes())
    {
        return refuse(Status::NotGranted);
    }
    perform(pin, request, granted, window)
}

fn perform(pin: &Pin, request: Request<'_>, granted: &[Block], window: &mut impl Window) -> Reply {
    let refuse = |status| Reply { status, value: 0 };
    let facts = pin.facts;
    match request.op {
        Op::Query => {
            let proven = facts.mode.is_some()
                && facts.direction.is_some()
                && facts.input.is_some()
                && facts.output.is_some()
                && facts.pull.is_some();
            refuse(if proven {
                Status::Ok
            } else {
                Status::NotProven
            })
        }
        Op::Mode => match facts.mode {
            Some(field) => write_field(field, request.value, granted, window),
            None => refuse(Status::NotProven),
        },
        Op::Direction => match facts.direction {
            Some(field) if request.value <= 1 => write_field(field, request.value, granted, window),
            Some(_) => refuse(Status::Malformed),
            None => refuse(Status::NotProven),
        },
        Op::Write => match facts.output {
            Some(field) if request.value <= 1 => write_field(field, request.value, granted, window),
            Some(_) => refuse(Status::Malformed),
            None => refuse(Status::NotProven),
        },
        Op::Read => match facts.input {
            Some(field) => match read_field(field, granted, window) {
                Some(level) => Reply {
                    status: Status::Ok,
                    value: level as u8,
                },
                None => refuse(Status::WindowNotGranted),
            },
            None => refuse(Status::NotProven),
        },
        Op::Pull => match facts.pull {
            Some(pull) if request.value <= 2 => {
                let (up, down) = match request.value {
                    1 => (1, 0),
                    2 => (0, 1),
                    _ => (0, 0),
                };
                let wrote = write_field(pull.up, up, granted, window);
                if wrote.status != Status::Ok {
                    return wrote;
                }
                write_field(pull.down, down, granted, window)
            }
            Some(_) => refuse(Status::Malformed),
            None => refuse(Status::NotProven),
        },
    }
}

fn read_field(field: Field, granted: &[Block], window: &mut impl Window) -> Option<u32> {
    if !granted.contains(&field.block) || field.max_value().is_none() {
        return None;
    }
    let word = window.read(field.block, field.offset)?;
    Some((word >> field.bit) & field.max_value()?)
}

/// Writes one field of its word and leaves every other bit of the word as it was.
fn write_field(field: Field, value: u8, granted: &[Block], window: &mut impl Window) -> Reply {
    let refuse = |status| Reply { status, value: 0 };
    let Some(mask) = field.max_value() else {
        return refuse(Status::NotProven);
    };
    if !granted.contains(&field.block) {
        return refuse(Status::WindowNotGranted);
    }
    if u32::from(value) > mask {
        return refuse(Status::Malformed);
    }
    let Some(word) = window.read(field.block, field.offset) else {
        return refuse(Status::WindowNotGranted);
    };
    let shifted = mask << field.bit;
    let updated = (word & !shifted) | ((u32::from(value) << field.bit) & shifted);
    if window.write(field.block, field.offset, updated) {
        Reply {
            status: Status::Ok,
            value: 0,
        }
    } else {
        refuse(Status::WindowNotGranted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::PinFacts;
    use pinproto::MAX_REQUEST_BYTES;

    /// A register file of the base block, addressed by offset.
    struct Bus {
        words: [(u32, u32); 8],
        writes: u32,
    }

    impl Bus {
        fn new(words: &[(u32, u32)]) -> Self {
            let mut table = [(0, 0); 8];
            table[..words.len()].copy_from_slice(words);
            Self {
                words: table,
                writes: 0,
            }
        }

        fn word(&self, offset: u32) -> u32 {
            self.words
                .iter()
                .find(|(at, _)| *at == offset)
                .map_or(0, |(_, value)| *value)
        }
    }

    impl Window for Bus {
        fn read(&mut self, block: Block, offset: u32) -> Option<u32> {
            (block == Block::Base).then(|| self.word(offset))
        }

        fn write(&mut self, block: Block, offset: u32, value: u32) -> bool {
            if block != Block::Base {
                return false;
            }
            self.writes += 1;
            match self.words.iter_mut().find(|(at, _)| *at == offset) {
                Some(slot) => slot.1 = value,
                None => return false,
            }
            true
        }
    }

    const KEYBOARD_BASE: Field = Field {
        block: Block::Base,
        offset: 0x0010,
        bit: 8,
        width: 1,
    };

    fn proven_pin() -> Pin {
        Pin {
            number: 40,
            name: "GPIO40",
            facts: PinFacts {
                mode: Some(Field {
                    block: Block::Base,
                    offset: 0x0350,
                    bit: 0,
                    width: 4,
                }),
                direction: Some(KEYBOARD_BASE),
                input: Some(Field {
                    offset: 0x0210,
                    ..KEYBOARD_BASE
                }),
                output: Some(Field {
                    offset: 0x0110,
                    ..KEYBOARD_BASE
                }),
                pull: None,
            },
        }
    }

    const UNPROVEN: &[Pin] = &[Pin {
        number: 26,
        name: "GPIO26",
        facts: PinFacts {
            mode: None,
            direction: None,
            input: None,
            output: None,
            pull: None,
        },
    }];

    const WAKE_ONLY: &[Client] = &[Client {
        badge: 1,
        pins: &["GPIO40"],
    }];

    fn request(op: Op, pin: &[u8], value: u8) -> [u8; MAX_REQUEST_BYTES] {
        let mut out = [0u8; MAX_REQUEST_BYTES];
        let length = Request { op, pin, value }
            .encode(&mut out)
            .expect("encodes");
        out[length..].fill(0);
        out
    }

    fn length_of(bytes: &[u8; MAX_REQUEST_BYTES]) -> usize {
        3 + usize::from(bytes[1])
    }

    #[test]
    fn a_request_from_a_client_without_a_badge_is_refused_before_it_is_read() {
        let bytes = request(Op::Write, b"GPIO40", 1);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            0,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::ClientUnknown);
        assert_eq!(bus.writes, 0);
    }

    #[test]
    fn a_badge_with_no_client_entry_is_refused_as_unknown() {
        let bytes = request(Op::Write, b"GPIO40", 1);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            2,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::ClientUnknown);
    }

    #[test]
    fn a_pin_the_client_grant_does_not_cover_is_refused_even_when_proven() {
        let bytes = request(Op::Write, b"GPIO61", 1);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::UnknownPin);
        let pin_outside_grant = Pin {
            name: "GPIO61",
            ..proven_pin()
        };
        let reply = answer(
            &[pin_outside_grant],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::NotGranted);
        assert_eq!(bus.writes, 0);
    }

    #[test]
    fn an_unproven_pin_is_never_written_or_read_for_any_operation() {
        for op in [Op::Mode, Op::Direction, Op::Read, Op::Write, Op::Pull] {
            let bytes = request(op, b"GPIO26", 1);
            let client = [Client {
                badge: 1,
                pins: &["GPIO26"],
            }];
            let mut bus = Bus::new(&[]);
            let reply = answer(
                UNPROVEN,
                &client,
                &[Block::Base],
                1,
                &bytes[..length_of(&bytes)],
                &mut bus,
            );
            assert_eq!(reply.status, Status::NotProven, "{op:?}");
            assert_eq!(bus.writes, 0);
        }
    }

    #[test]
    fn a_query_reports_ok_only_when_every_field_of_the_pin_is_proven() {
        let bytes = request(Op::Query, b"GPIO40", 0);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::NotProven);
    }

    #[test]
    fn a_write_changes_its_own_bit_and_keeps_its_neighbours() {
        let bytes = request(Op::Write, b"GPIO40", 1);
        let mut bus = Bus::new(&[(0x0110, 0xFFFF_FEFF)]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::Ok);
        assert_eq!(bus.word(0x0110), 0xFFFF_FFFF);
    }

    #[test]
    fn a_read_returns_the_level_of_its_own_bit() {
        let bytes = request(Op::Read, b"GPIO40", 0);
        let mut bus = Bus::new(&[(0x0210, 1 << 8)]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(
            reply,
            Reply {
                status: Status::Ok,
                value: 1
            }
        );
    }

    #[test]
    fn a_field_in_a_block_the_window_does_not_cover_is_refused_and_not_written() {
        let mut pin = proven_pin();
        pin.facts.output = Some(Field {
            block: Block::Tm,
            ..KEYBOARD_BASE
        });
        let bytes = request(Op::Write, b"GPIO40", 1);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[pin],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::WindowNotGranted);
        assert_eq!(bus.writes, 0);
    }

    #[test]
    fn a_value_wider_than_its_field_is_refused_as_malformed() {
        let bytes = request(Op::Direction, b"GPIO40", 2);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::Malformed);
        assert_eq!(bus.writes, 0);
    }

    #[test]
    fn a_pull_without_proven_pull_fields_is_not_written() {
        let bytes = request(Op::Pull, b"GPIO40", 1);
        let mut bus = Bus::new(&[]);
        let reply = answer(
            &[proven_pin()],
            WAKE_ONLY,
            &[Block::Base],
            1,
            &bytes[..length_of(&bytes)],
            &mut bus,
        );
        assert_eq!(reply.status, Status::NotProven);
        assert_eq!(bus.writes, 0);
    }

    #[test]
    fn the_block_bases_are_the_device_tree_register_windows() {
        assert_eq!(Block::Base.base(), 0x1000_5000);
        assert_eq!(Block::Rt.base(), 0x11B2_0000);
        assert_eq!(Block::Tl.base(), 0x11F3_0000);
    }

    #[test]
    fn every_client_badge_is_one_the_badge_space_holds() {
        assert!(
            CLIENTS
                .iter()
                .all(|client| (1..=CLIENT_BADGES).contains(&client.badge))
        );
    }

    #[test]
    fn the_keyboard_client_is_never_granted_the_power_or_transmit_enable() {
        let keyboard = CLIENTS
            .iter()
            .find(|client| client.badge == KEYBOARD_BADGE)
            .expect("the keyboard client is declared");
        assert!(keyboard.pins.contains(&"GPIO26"));
        assert!(!keyboard.pins.contains(&"GPIO61"));
        assert!(!keyboard.pins.contains(&"GPIO71"));
    }

    // Rule: the display client holds the panel lines and never the keyboard's pins, so a display
    // request cannot drive the keyboard's power or transmit enable.
    #[test]
    fn the_display_client_is_granted_the_panel_lines_and_no_keyboard_pin() {
        let display = CLIENTS
            .iter()
            .find(|client| client.badge == DISPLAY_BADGE)
            .expect("the display client is declared");
        assert!(display.pins.contains(&"GPIO41"));
        assert!(display.pins.contains(&"GPIO184"));
        assert!(!display.pins.contains(&"GPIO26"));
        assert!(!display.pins.contains(&"GPIO71"));
    }
}
