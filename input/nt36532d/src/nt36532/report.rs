//! The touch report of the NT36532, read as one full-duplex SPI transfer.
//!
//! The transfer is `READ_BYTES` long. Its first byte is the command, zero for a report, and the
//! answer begins at the second byte. `report` below is that answer, `REPORT_BYTES` long.
//! Byte positions are facts from the vendor touch driver's report decode.

pub const READ_BYTES: usize = 109;
pub const REPORT_BYTES: usize = READ_BYTES - 1;
pub const FINGER_SLOTS: usize = 10;

const RECORD_BYTES: usize = 6;
const CHECKSUM_AT: usize = 64;
pub const MAX_X: u16 = 18400;
pub const MAX_Y: u16 = 29440;

/// A finger the controller reports as in contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact {
    /// Zero-based finger slot, from the record's id field.
    pub slot: u8,
    /// Controller units: ten per pixel, on the panel's raw axes. Mapping to the display is the
    /// consumer's job.
    pub x: u16,
    pub y: u16,
    pub pressure: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Length,
    Checksum,
    /// A record names a finger slot, or a coordinate, outside the controller's range.
    Range,
}

/// The fingers in contact in one report, in slot order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contacts {
    slots: [Option<Contact>; FINGER_SLOTS],
}

impl Contacts {
    pub fn iter(&self) -> impl Iterator<Item = Contact> + '_ {
        self.slots.iter().flatten().copied()
    }
}

/// Decodes one report. The checksum byte is the two's complement of the sum of the bytes before
/// it, and a bad checksum or an out-of-range record refuses the whole report.
pub fn parse(report: &[u8]) -> Result<Contacts, Error> {
    if report.len() != REPORT_BYTES {
        return Err(Error::Length);
    }
    let sum = report[..CHECKSUM_AT]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    if sum.wrapping_neg() != report[CHECKSUM_AT] {
        return Err(Error::Checksum);
    }
    let mut slots = [None; FINGER_SLOTS];
    for record in report
        .as_chunks::<RECORD_BYTES>()
        .0
        .iter()
        .take(FINGER_SLOTS)
    {
        let status = record[0];
        let id = status >> 3;
        let state = status & 0x7;
        if id == 0 || !matches!(state, 1 | 2) {
            continue;
        }
        let slot = usize::from(id - 1);
        let x = u16::from_be_bytes([record[1], record[2]]);
        let y = u16::from_be_bytes([record[3], record[4]]);
        if slot >= FINGER_SLOTS || x > MAX_X || y > MAX_Y {
            return Err(Error::Range);
        }
        slots[slot] = Some(Contact {
            slot: slot as u8,
            x,
            y,
            pressure: record[5],
        });
    }
    Ok(Contacts { slots })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// A report with the given records and a correct checksum.
    fn report_with(records: &[(usize, [u8; RECORD_BYTES])]) -> [u8; REPORT_BYTES] {
        let mut report = [0u8; REPORT_BYTES];
        for (index, record) in records {
            report[index * RECORD_BYTES..(index + 1) * RECORD_BYTES].copy_from_slice(record);
        }
        let sum = report[..CHECKSUM_AT]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        report[CHECKSUM_AT] = sum.wrapping_neg();
        report
    }

    #[test]
    fn a_pressed_finger_is_reported_at_its_slot_with_big_endian_coordinates() {
        let report = report_with(&[(0, [(1 << 3) | 1, 0x12, 0x34, 0x56, 0x78, 9])]);
        let contacts = parse(&report).expect("checksum and ranges hold");
        assert_eq!(
            contacts.iter().collect::<Vec<_>>(),
            [Contact {
                slot: 0,
                x: 0x1234,
                y: 0x5678,
                pressure: 9,
            }]
        );
    }

    #[test]
    fn a_record_whose_state_is_not_down_or_move_is_not_a_contact() {
        let report = report_with(&[(2, [(3 << 3) | 3, 0x10, 0x00, 0x10, 0x00, 1])]);
        assert_eq!(parse(&report).expect("parses").iter().count(), 0);
    }

    #[test]
    fn a_report_with_a_wrong_checksum_is_refused_whole() {
        let mut report = report_with(&[(0, [(1 << 3) | 1, 0, 1, 0, 1, 1])]);
        report[CHECKSUM_AT] ^= 1;
        assert_eq!(parse(&report), Err(Error::Checksum));
    }

    #[test]
    fn a_coordinate_past_the_panel_range_refuses_the_report() {
        let report = report_with(&[(0, [(1 << 3) | 1, 0x48, 0x01, 0, 0, 1])]);
        assert_eq!(parse(&report), Err(Error::Range));
    }

    #[test]
    fn a_finger_id_past_the_last_slot_refuses_the_report() {
        let report = report_with(&[(0, [(11 << 3) | 1, 0, 1, 0, 1, 1])]);
        assert_eq!(parse(&report), Err(Error::Range));
    }

    #[test]
    fn a_report_of_another_length_is_refused_before_its_checksum_is_read() {
        assert_eq!(parse(&[0u8; 10]), Err(Error::Length));
    }
}
