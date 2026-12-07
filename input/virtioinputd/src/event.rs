pub const EVENT_BYTES: usize = 8;
pub const SLOTS: usize = 16;

const TYPE_SYN: u16 = 0x00;
const TYPE_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0x00;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub fn decode(bytes: &[u8]) -> Option<Event> {
    let record = <&[u8; EVENT_BYTES]>::try_from(bytes).ok()?;
    Some(Event {
        kind: u16::from_le_bytes([record[0], record[1]]),
        code: u16::from_le_bytes([record[2], record[3]]),
        value: i32::from_le_bytes([record[4], record[5], record[6], record[7]]),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Touch {
    pub contact: u16,
    pub x: u16,
    pub y: u16,
    pub touching: bool,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    tracking: Option<i32>,
    x: i32,
    y: i32,
    changed: bool,
    reported: Option<(u16, u16)>,
}

/// Turns the multi-touch protocol stream into contact reports. Positions are held per slot until
/// the frame's SYN_REPORT, so a frame that moves a contact is reported once, and a lifted contact
/// is reported at the last position it was seen at.
pub struct Tracker {
    slots: [Slot; SLOTS],
    current: Option<usize>,
    ranges: [(i32, i32); 2],
}

impl Tracker {
    pub fn new(x: (i32, i32), y: (i32, i32)) -> Self {
        Self {
            slots: [Slot::default(); SLOTS],
            current: Some(0),
            ranges: [x, y],
        }
    }

    pub fn feed(&mut self, event: Event, emit: &mut impl FnMut(Touch)) {
        match (event.kind, event.code) {
            (TYPE_SYN, SYN_REPORT) => self.flush(emit),
            (TYPE_ABS, ABS_MT_SLOT) => {
                self.current = usize::try_from(event.value)
                    .ok()
                    .filter(|slot| *slot < SLOTS);
            }
            (TYPE_ABS, ABS_MT_TRACKING_ID) => self.update(|slot| {
                slot.tracking = (event.value >= 0).then_some(event.value);
            }),
            (TYPE_ABS, ABS_MT_POSITION_X) => self.update(|slot| slot.x = event.value),
            (TYPE_ABS, ABS_MT_POSITION_Y) => self.update(|slot| slot.y = event.value),
            _ => {}
        }
    }

    fn update(&mut self, change: impl FnOnce(&mut Slot)) {
        if let Some(index) = self.current {
            let slot = &mut self.slots[index];
            change(slot);
            slot.changed = true;
        }
    }

    fn inside(&self, axis: usize, value: i32) -> Option<u16> {
        let (min, max) = self.ranges[axis];
        if (min..=max).contains(&value) {
            u16::try_from(value).ok()
        } else {
            None
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(Touch)) {
        for index in 0..SLOTS {
            let slot = self.slots[index];
            if !slot.changed {
                continue;
            }
            self.slots[index].changed = false;
            let contact = index as u16;
            match (slot.tracking, slot.reported) {
                (Some(_), _) => {
                    let (Some(x), Some(y)) = (self.inside(0, slot.x), self.inside(1, slot.y))
                    else {
                        continue;
                    };
                    self.slots[index].reported = Some((x, y));
                    emit(Touch {
                        contact,
                        x,
                        y,
                        touching: true,
                    });
                }
                (None, Some((x, y))) => {
                    self.slots[index].reported = None;
                    emit(Touch {
                        contact,
                        x,
                        y,
                        touching: false,
                    });
                }
                (None, None) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn bytes(kind: u16, code: u16, value: i32) -> [u8; EVENT_BYTES] {
        let mut record = [0u8; EVENT_BYTES];
        record[0..2].copy_from_slice(&kind.to_le_bytes());
        record[2..4].copy_from_slice(&code.to_le_bytes());
        record[4..8].copy_from_slice(&value.to_le_bytes());
        record
    }

    fn event(kind: u16, code: u16, value: i32) -> Event {
        decode(&bytes(kind, code, value)).unwrap()
    }

    fn run(tracker: &mut Tracker, stream: &[Event]) -> Vec<Touch> {
        let mut out = Vec::new();
        for event in stream {
            tracker.feed(*event, &mut |touch| out.push(touch));
        }
        out
    }

    fn tracker() -> Tracker {
        Tracker::new((0, 32767), (0, 32767))
    }

    #[test]
    fn a_record_keeps_its_type_code_and_signed_value_in_little_endian() {
        assert_eq!(
            decode(&bytes(3, 0x39, -1)),
            Some(Event {
                kind: 3,
                code: 0x39,
                value: -1
            })
        );
    }

    #[test]
    fn a_record_that_is_not_eight_bytes_is_refused() {
        assert_eq!(decode(&[0u8; 7]), None);
        assert_eq!(decode(&[0u8; 9]), None);
    }

    #[test]
    fn a_position_is_reported_only_when_its_frame_ends() {
        let mut tracker = tracker();
        let out = run(
            &mut tracker,
            &[
                event(3, ABS_MT_TRACKING_ID, 7),
                event(3, ABS_MT_POSITION_X, 100),
                event(3, ABS_MT_POSITION_Y, 200),
            ],
        );
        assert!(out.is_empty());
        let out = run(&mut tracker, &[event(0, SYN_REPORT, 0)]);
        assert_eq!(
            out,
            [Touch {
                contact: 0,
                x: 100,
                y: 200,
                touching: true
            }]
        );
    }

    #[test]
    fn a_contact_lifted_in_a_later_frame_is_released_at_its_last_position() {
        let mut tracker = tracker();
        run(
            &mut tracker,
            &[
                event(3, ABS_MT_TRACKING_ID, 7),
                event(3, ABS_MT_POSITION_X, 100),
                event(3, ABS_MT_POSITION_Y, 200),
                event(0, SYN_REPORT, 0),
            ],
        );
        let out = run(
            &mut tracker,
            &[event(3, ABS_MT_TRACKING_ID, -1), event(0, SYN_REPORT, 0)],
        );
        assert_eq!(
            out,
            [Touch {
                contact: 0,
                x: 100,
                y: 200,
                touching: false
            }]
        );
    }

    #[test]
    fn a_frame_under_a_second_slot_reports_that_slot_as_the_contact() {
        let mut tracker = tracker();
        let out = run(
            &mut tracker,
            &[
                event(3, ABS_MT_SLOT, 2),
                event(3, ABS_MT_TRACKING_ID, 9),
                event(3, ABS_MT_POSITION_X, 5),
                event(3, ABS_MT_POSITION_Y, 6),
                event(0, SYN_REPORT, 0),
            ],
        );
        assert_eq!(
            out,
            [Touch {
                contact: 2,
                x: 5,
                y: 6,
                touching: true
            }]
        );
    }

    #[test]
    fn a_position_outside_the_declared_axis_is_not_reported() {
        let mut tracker = Tracker::new((0, 100), (0, 100));
        let out = run(
            &mut tracker,
            &[
                event(3, ABS_MT_TRACKING_ID, 1),
                event(3, ABS_MT_POSITION_X, 101),
                event(3, ABS_MT_POSITION_Y, 50),
                event(0, SYN_REPORT, 0),
            ],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn a_slot_past_the_tracker_capacity_is_ignored() {
        let mut tracker = tracker();
        let out = run(
            &mut tracker,
            &[
                event(3, ABS_MT_SLOT, SLOTS as i32),
                event(3, ABS_MT_TRACKING_ID, 1),
                event(3, ABS_MT_POSITION_X, 5),
                event(3, ABS_MT_POSITION_Y, 5),
                event(0, SYN_REPORT, 0),
            ],
        );
        assert!(out.is_empty());
    }
}
