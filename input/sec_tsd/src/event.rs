pub const EVENT_BYTES: usize = 8;
pub const RAW_EXTENT: u32 = 4096;
pub const PANEL_WIDTH: u32 = 1440;
pub const PANEL_HEIGHT: u32 = 2960;

const EVENT_COORDINATE: u8 = 0;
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
    let raw_x = (u32::from(x_high) << 4) | u32::from(low >> 4);
    let raw_y = (u32::from(y_high) << 4) | u32::from(low & 0x0f);
    Some(Touch {
        contact,
        action,
        x: panel(raw_x, PANEL_WIDTH),
        y: panel(raw_y, PANEL_HEIGHT),
    })
}

fn panel(raw: u32, extent: u32) -> u16 {
    (raw * extent / RAW_EXTENT) as u16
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
        assert_eq!((touch.x, touch.y), (103, 601));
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
    fn every_raw_coordinate_lands_on_a_pixel_inside_the_panel() {
        for raw in 0..RAW_EXTENT {
            assert!(panel(raw, PANEL_WIDTH) < PANEL_WIDTH as u16);
            assert!(panel(raw, PANEL_HEIGHT) < PANEL_HEIGHT as u16);
        }
    }
}
