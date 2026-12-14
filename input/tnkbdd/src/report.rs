//! The key report of the keyboard and the edges it makes. The keyboard reports a boot-protocol
//! keyboard: one modifier byte and six usages. Each edge is one key going down or up, in the
//! HID keyboard page.

use crate::frame::{Frame, Refusal};
use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::{SOURCE_PAGE_KEYBOARD, SourceRecord};

/// The frame type of a key report.
pub const KEY_REPORT: u8 = 0x61;
/// The data length a key report carries: the modifier byte and six usages.
pub const KEY_DATA_LEN: usize = 7;
/// The first and last usage of the keyboard page a key may name.
const USAGE_FIRST: u8 = 0x04;
const USAGE_LAST: u8 = 0xE7;
/// The usage of the left control key. The modifier bits follow it in boot order.
const MODIFIER_FIRST: u8 = 0xE0;
const MODIFIERS: u8 = 8;
/// The most edges one report change makes: every modifier and every usage, released and pressed.
pub const MAX_EDGES: usize = 2 * (MODIFIERS as usize + 6);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyReport {
    pub modifiers: u8,
    pub keys: [u8; 6],
}

/// One key going down or up, named by its HID usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub usage: u8,
    pub down: bool,
}

/// Reads a key report from a frame. A frame of another type is not a key report, and the caller
/// logs it and drops it.
pub fn key_report(frame: &Frame<'_>) -> Result<Option<KeyReport>, Refusal> {
    if frame.kind != KEY_REPORT {
        return Ok(None);
    }
    let data: &[u8; KEY_DATA_LEN] = frame.data.try_into().map_err(|_| Refusal::BadLength)?;
    let mut report = KeyReport {
        modifiers: data[0],
        keys: [0; 6],
    };
    for (slot, &usage) in report.keys.iter_mut().zip(&data[1..]) {
        match usage {
            // No key, or the rollover and post-fail markers, which carry no edge.
            0..=3 => {}
            USAGE_FIRST..=USAGE_LAST => *slot = usage,
            _ => return Err(Refusal::BadUsage),
        }
    }
    Ok(Some(report))
}

/// The edges that turn `previous` into `next`. Releases come before presses, modifiers before keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edges {
    items: [Edge; MAX_EDGES],
    length: usize,
}

impl Edges {
    fn new() -> Self {
        Self {
            items: [Edge {
                usage: 0,
                down: false,
            }; MAX_EDGES],
            length: 0,
        }
    }

    fn push(&mut self, usage: u8, down: bool) {
        self.items[self.length] = Edge { usage, down };
        self.length += 1;
    }

    pub fn as_slice(&self) -> &[Edge] {
        &self.items[..self.length]
    }
}

fn modifier_usage(bit: u8) -> u8 {
    MODIFIER_FIRST + bit
}

pub fn edges(previous: &KeyReport, next: &KeyReport) -> Edges {
    let mut out = Edges::new();
    for bit in 0..MODIFIERS {
        let mask = 1 << bit;
        let was = previous.modifiers & mask != 0;
        let now = next.modifiers & mask != 0;
        if was && !now {
            out.push(modifier_usage(bit), false);
        }
    }
    for &usage in &previous.keys {
        if usage >= USAGE_FIRST && !next.keys.contains(&usage) {
            out.push(usage, false);
        }
    }
    for bit in 0..MODIFIERS {
        let mask = 1 << bit;
        let was = previous.modifiers & mask != 0;
        let now = next.modifiers & mask != 0;
        if !was && now {
            out.push(modifier_usage(bit), true);
        }
    }
    for &usage in &next.keys {
        if usage >= USAGE_FIRST && !previous.keys.contains(&usage) {
            out.push(usage, true);
        }
    }
    out
}

/// The keys held after the last report. A detach releases every one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held(KeyReport);

impl Held {
    /// The edges of `report` against the held keys, which become `report`.
    pub fn update(&mut self, report: KeyReport) -> Edges {
        let out = edges(&self.0, &report);
        self.0 = report;
        out
    }

    /// Releases every held key and forgets them.
    pub fn release_all(&mut self) -> Edges {
        let out = edges(&self.0, &KeyReport::default());
        self.0 = KeyReport::default();
        out
    }
}

/// The input-source record of one edge, on the keyboard device the source names.
pub fn record(edge: Edge) -> SourceRecord {
    SourceRecord::Key {
        device: INPUT_DEVICE_SOURCE_FIRST,
        page: SOURCE_PAGE_KEYBOARD,
        usage: u16::from(edge.usage),
        down: edge.down,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_of(kind: u8, data: &[u8]) -> Frame<'_> {
        Frame { kind, data }
    }

    #[test]
    fn a_key_report_reads_its_modifier_byte_and_its_six_usages() {
        let data = [0x02, 0x04, 0x05, 0, 0, 0, 0];
        let report = key_report(&frame_of(KEY_REPORT, &data))
            .expect("a key report of seven data bytes reads")
            .expect("type a is a key report");
        assert_eq!(report.modifiers, 0x02);
        assert_eq!(report.keys, [0x04, 0x05, 0, 0, 0, 0]);
    }

    #[test]
    fn a_frame_of_another_type_is_not_a_key_report() {
        assert_eq!(key_report(&frame_of(0x62, &[0; 7])), Ok(None));
    }

    #[test]
    fn a_key_report_of_the_wrong_length_is_refused() {
        assert_eq!(
            key_report(&frame_of(KEY_REPORT, &[0; 6])),
            Err(Refusal::BadLength)
        );
    }

    #[test]
    fn a_usage_past_the_keyboard_page_is_refused_and_a_rollover_marker_is_no_key() {
        assert_eq!(
            key_report(&frame_of(KEY_REPORT, &[0, 0, 0xE8, 0, 0, 0, 0])),
            Err(Refusal::BadUsage)
        );
        let report = key_report(&frame_of(KEY_REPORT, &[0, 0, 1, 0, 0, 0, 0]))
            .expect("a rollover marker is not a usage")
            .expect("type a");
        assert_eq!(report.keys, [0; 6]);
    }

    #[test]
    fn the_modifier_bits_map_to_the_left_and_right_keys_in_boot_order() {
        let up = KeyReport::default();
        let all = KeyReport {
            modifiers: 0xFF,
            keys: [0; 6],
        };
        let usages: Vec<u8> = edges(&up, &all)
            .as_slice()
            .iter()
            .map(|e| e.usage)
            .collect();
        assert_eq!(usages, (0xE0..=0xE7).collect::<Vec<u8>>());
    }

    #[test]
    fn a_key_pressed_and_held_reports_one_down_edge_and_then_none() {
        let mut held = Held::default();
        let first = held.update(KeyReport {
            modifiers: 0,
            keys: [0x04, 0, 0, 0, 0, 0],
        });
        assert_eq!(
            first.as_slice(),
            &[Edge {
                usage: 0x04,
                down: true
            }]
        );
        let again = held.update(KeyReport {
            modifiers: 0,
            keys: [0x04, 0, 0, 0, 0, 0],
        });
        assert!(again.as_slice().is_empty());
    }

    #[test]
    fn a_rollover_releases_before_it_presses_and_reports_each_key_once() {
        let mut held = Held::default();
        held.update(KeyReport {
            modifiers: 0,
            keys: [0x04, 0x05, 0, 0, 0, 0],
        });
        let change = held.update(KeyReport {
            modifiers: 0,
            keys: [0x05, 0x06, 0, 0, 0, 0],
        });
        assert_eq!(
            change.as_slice(),
            &[
                Edge {
                    usage: 0x04,
                    down: false
                },
                Edge {
                    usage: 0x06,
                    down: true
                },
            ]
        );
    }

    #[test]
    fn a_detach_releases_every_held_key_and_its_modifiers() {
        let mut held = Held::default();
        held.update(KeyReport {
            modifiers: 0x01,
            keys: [0x04, 0x05, 0, 0, 0, 0],
        });
        let released = held.release_all();
        assert_eq!(released.as_slice().len(), 3);
        assert!(released.as_slice().iter().all(|edge| !edge.down));
        assert!(held.release_all().as_slice().is_empty());
    }

    #[test]
    fn an_edge_becomes_a_key_record_on_the_keyboard_page_of_a_source_device() {
        let record = record(Edge {
            usage: 0x04,
            down: true,
        });
        assert_eq!(
            record,
            SourceRecord::Key {
                device: INPUT_DEVICE_SOURCE_FIRST,
                page: SOURCE_PAGE_KEYBOARD,
                usage: 0x04,
                down: true,
            }
        );
    }
}
