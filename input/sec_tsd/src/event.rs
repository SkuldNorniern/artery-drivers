use artery_abi::input::INPUT_DEVICE_SOURCE_FIRST;
use artery_abi::input_source::{SourceRecord, TOUCH_AXIS_X, TOUCH_AXIS_Y};

pub const EVENT_BYTES: usize = 8;
pub const RAW_EXTENT: u32 = 4096;

const EVENT_COORDINATE: u8 = 0;
const EVENT_STATUS: u8 = 1;
const STATUS_ERROR: u8 = 1;
/// Status id of the vendor event that reports a change of controller state, stock
/// `SEC_TS_VENDOR_STATE_CHANGED`.
const VENDOR_STATE_CHANGED: u8 = 0x61;
const ACTION_PRESS: u8 = 1;
const ACTION_MOVE: u8 = 2;
const ACTION_RELEASE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Press,
    Move,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Touch {
    pub contact: u16,
    pub action: Action,
    pub x: u16,
    pub y: u16,
}

pub fn axis_records() -> [SourceRecord; 2] {
    let max = (RAW_EXTENT - 1) as u16;
    [TOUCH_AXIS_X, TOUCH_AXIS_Y].map(|axis| SourceRecord::TouchAxis {
        device: INPUT_DEVICE_SOURCE_FIRST,
        axis,
        min: 0,
        max,
    })
}

/// A status event that reports no fault: stock handles it without acting on the touch. The error
/// type is the one that makes stock release every finger, so it is not informational.
pub fn is_informational(record: &[u8; EVENT_BYTES]) -> bool {
    record[0] & 0b11 == EVENT_STATUS && (record[0] >> 2) & 0xF != STATUS_ERROR
}

/// Names an event by its stock meaning, as `sec_ts_read_event` classifies it: the low two bits
/// of the first byte give the event id, and for a status event bits 2..6 give its type.
pub fn describe(record: &[u8; EVENT_BYTES]) -> &'static [u8] {
    match record[0] & 0b11 {
        EVENT_COORDINATE => b"sec_ts: event coordinate, bytes",
        EVENT_STATUS => match (record[0] >> 2) & 0xF {
            0 => b"sec_ts: event status command driven, bytes",
            1 => b"sec_ts: event status error, bytes",
            2 => b"sec_ts: event status info, bytes",
            3 => b"sec_ts: event status user input, bytes",
            6 => b"sec_ts: event status sponge info, bytes",
            7 if record[1] == VENDOR_STATE_CHANGED => {
                b"sec_ts: event status vendor state changed, bytes"
            }
            7 => b"sec_ts: event status vendor info, bytes",
            _ => b"sec_ts: event status other, bytes",
        },
        _ => b"sec_ts: event other kind, bytes",
    }
}

pub fn decode(bytes: &[u8]) -> Option<Touch> {
    let record = <&[u8; EVENT_BYTES]>::try_from(bytes).ok()?;
    let [head, x_high, y_high, low, ..] = *record;
    if head & 0b11 != EVENT_COORDINATE {
        return None;
    }
    let touch_id = (head >> 2) & 0b1111;
    let contact = u16::from(touch_id.checked_sub(1)?);
    let action = match head >> 6 {
        ACTION_PRESS => Action::Press,
        ACTION_MOVE => Action::Move,
        ACTION_RELEASE => Action::Release,
        _ => return None,
    };
    let x = (u32::from(x_high) << 4) | u32::from(low >> 4);
    let y = (u32::from(y_high) << 4) | u32::from(low & 0x0f);
    Some(Touch {
        contact,
        action,
        x: x as u16,
        y: y as u16,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(head: u8, x_high: u8, y_high: u8, low: u8) -> [u8; EVENT_BYTES] {
        [head, x_high, y_high, low, 0, 0, 0, 0]
    }

    #[test]
    fn a_coordinate_joins_its_high_byte_with_the_nibble_in_byte_three() {
        let touch = decode(&record(0x44, 0x12, 0x34, 0x50)).unwrap();
        assert_eq!((touch.x, touch.y), (0x125, 0x340));
    }

    #[test]
    fn the_action_bits_of_the_first_byte_select_press_move_or_release() {
        let actions = [0x44, 0x84, 0xc4].map(|head| decode(&record(head, 0, 0, 0)).unwrap().action);
        assert_eq!(actions, [Action::Press, Action::Move, Action::Release]);
    }

    #[test]
    fn a_status_report_is_not_a_touch() {
        assert_eq!(decode(&record(0x45, 0, 0, 0)), None);
    }

    #[test]
    fn a_touch_id_of_zero_names_no_contact() {
        assert_eq!(decode(&record(0x40, 0, 0, 0)), None);
    }

    #[test]
    fn a_record_that_is_not_eight_bytes_is_refused() {
        assert_eq!(decode(&[0x44; 7]), None);
        assert_eq!(decode(&[0x44; 9]), None);
    }

    #[test]
    fn a_vendor_state_change_is_named_by_the_status_it_reports() {
        let bytes = [0x1d, 0x61, 0x02, 0x02, 0x03, 0, 0, 0];
        assert_eq!(
            describe(&bytes),
            b"sec_ts: event status vendor state changed, bytes"
        );
    }

    #[test]
    fn a_status_error_is_not_informational_and_a_state_report_is() {
        assert!(is_informational(&record(0x1d, 0x61, 2, 2)));
        assert!(is_informational(&record(0x09, 0x01, 0x01, 0)));
        assert!(!is_informational(&record(0x05, 0x01, 0, 0)));
        assert!(!is_informational(&record(0x44, 0, 0, 0)));
    }

    #[test]
    fn a_raw_coordinate_never_exceeds_the_maximum_the_axis_declares() {
        let touch = decode(&record(0x44, 0xff, 0xff, 0xff)).unwrap();
        assert_eq!((touch.x, touch.y), (4095, 4095));
        let declared = axis_records().map(|record| match record {
            SourceRecord::TouchAxis { max, .. } => max,
            _ => 0,
        });
        assert_eq!(declared, [4095, 4095]);
    }
}
