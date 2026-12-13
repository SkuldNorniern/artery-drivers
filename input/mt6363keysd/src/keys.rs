use artery_abi::input::{INPUT_PAGE_CONSUMER, INPUT_PAGE_GENERIC_DESKTOP};

/// The HID usage of the power key, the same one the GPIO power key reports.
pub const POWER_USAGE: (u16, u16) = (INPUT_PAGE_GENERIC_DESKTOP, 0x81);
/// The HID usage of volume up, the same one the GPIO volume key reports.
pub const VOLUME_UP_USAGE: (u16, u16) = (INPUT_PAGE_CONSUMER, 0xE9);

/// Where the two keys sit in the MT6363 key status. Not verified on this board yet, so the layout
/// is `None` and the driver refuses to start rather than read a guessed bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub status_register: u16,
    pub power_bit: u8,
    pub volume_up_bit: u8,
}

pub const LAYOUT: Option<Layout> = None;

pub const UNVERIFIED_REASON: &str = "the MT6363 key status layout is not verified on this board";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub page: u16,
    pub usage: u16,
    pub down: bool,
}

/// The last state of each key. A status that repeats the last one yields no edges.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tracker {
    power: bool,
    volume_up: bool,
}

impl Tracker {
    /// The edges between the last status and `status`, power first, volume up second.
    pub fn update(&mut self, status: u8, layout: &Layout) -> [Option<Edge>; 2] {
        let power = status & layout.power_bit != 0;
        let volume_up = status & layout.volume_up_bit != 0;
        let edges = [
            edge(self.power, power, POWER_USAGE),
            edge(self.volume_up, volume_up, VOLUME_UP_USAGE),
        ];
        self.power = power;
        self.volume_up = volume_up;
        edges
    }
}

fn edge(was: bool, now: bool, usage: (u16, u16)) -> Option<Edge> {
    (was != now).then_some(Edge {
        page: usage.0,
        usage: usage.1,
        down: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT_FOR_TEST: Layout = Layout {
        status_register: 0,
        power_bit: 0x01,
        volume_up_bit: 0x02,
    };

    #[test]
    fn a_volume_up_press_reports_one_consumer_down_edge_and_its_release_one_up_edge() {
        let mut tracker = Tracker::default();
        let down = tracker.update(0x02, &LAYOUT_FOR_TEST);
        assert_eq!(
            down,
            [
                None,
                Some(Edge {
                    page: INPUT_PAGE_CONSUMER,
                    usage: 0xE9,
                    down: true,
                }),
            ]
        );
        let up = tracker.update(0x00, &LAYOUT_FOR_TEST);
        assert_eq!(
            up,
            [
                None,
                Some(Edge {
                    page: INPUT_PAGE_CONSUMER,
                    usage: 0xE9,
                    down: false,
                }),
            ]
        );
    }

    #[test]
    fn a_held_key_reports_no_edge_until_it_changes() {
        let mut tracker = Tracker::default();
        tracker.update(0x01, &LAYOUT_FOR_TEST);
        assert_eq!(tracker.update(0x01, &LAYOUT_FOR_TEST), [None, None]);
    }

    #[test]
    fn both_keys_in_one_status_report_their_own_edges_in_order() {
        let mut tracker = Tracker::default();
        let edges = tracker.update(0x03, &LAYOUT_FOR_TEST);
        assert_eq!(
            edges,
            [
                Some(Edge {
                    page: INPUT_PAGE_GENERIC_DESKTOP,
                    usage: 0x81,
                    down: true,
                }),
                Some(Edge {
                    page: INPUT_PAGE_CONSUMER,
                    usage: 0xE9,
                    down: true,
                }),
            ]
        );
    }

    #[test]
    fn the_board_refuses_to_start_while_the_key_layout_is_unverified() {
        assert_eq!(LAYOUT, None);
    }
}
