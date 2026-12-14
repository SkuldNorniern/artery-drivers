//! The UART framing of the keyboard. A frame on the wire is a start byte, a raw type byte and a body
//! of two wire bytes per decoded byte. The first body byte names the table row the whole body is
//! coded in, and the last decoded byte is a checksum over the wire bytes before it.

/// The table of wire values, eight rows of sixteen. A decoded nibble maps to one value of the row
/// the frame names. No value is a framing byte, so a body byte can never be mistaken for one.
pub const TABLE: [u8; 128] = [
    0xe8, 0x39, 0x10, 0xbd, 0x3a, 0xa5, 0xc0, 0xa9, 0xd3, 0x35, 0xe0, 0xeb, 0xb0, 0x19, 0xed, 0x1f,
    0xd1, 0xd5, 0xe6, 0xbc, 0xd4, 0xcc, 0xf9, 0xce, 0xd0, 0xfb, 0xe5, 0xa1, 0xb1, 0xfd, 0x13, 0x1e,
    0xc6, 0xca, 0xa4, 0x11, 0xf6, 0xbf, 0xee, 0xdc, 0xd2, 0xda, 0xf3, 0xa2, 0xcb, 0x1c, 0xc8, 0x18,
    0x33, 0x3f, 0xe3, 0xab, 0x38, 0xbb, 0xc3, 0xd8, 0xd6, 0x12, 0xb3, 0x30, 0xe2, 0x32, 0xa0, 0x1d,
    0xde, 0xac, 0xe9, 0xae, 0xf1, 0xba, 0xc4, 0xe7, 0xcf, 0xec, 0xea, 0xb4, 0xf4, 0xfe, 0x14, 0xb2,
    0x3d, 0x3b, 0xdd, 0xb7, 0xef, 0xb8, 0xc5, 0xcd, 0xaa, 0xdf, 0xbe, 0x37, 0xf5, 0xf8, 0xaf, 0x3c,
    0x34, 0x3e, 0xa7, 0xad, 0xb5, 0x16, 0x1a, 0xfc, 0xe4, 0xb6, 0xff, 0xc2, 0x36, 0xd7, 0xc9, 0x1b,
    0x17, 0xf0, 0xfa, 0xa8, 0xa3, 0xb9, 0xc7, 0xf2, 0x31, 0xd9, 0xe1, 0x15, 0xf7, 0xdb, 0xa6, 0xc1,
];

pub const PREAMBLE: u8 = 0x55;
pub const START: [u8; 2] = [0x25, 0x26];
pub const END: u8 = 0x2c;
const ROW_LENGTH: usize = 16;
const ROWS: usize = 8;

/// The most decoded bytes one frame carries: the length byte, the data and the checksum.
pub const MAX_DECODED: usize = 128;
/// The most wire bytes one frame carries: start, type and two wire bytes per decoded byte.
pub const MAX_WIRE: usize = 2 + 2 * MAX_DECODED;

/// Why a frame or a report is refused. Each one is logged and the frame is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The frame has no body, or the body is shorter than a length byte and a checksum.
    Short,
    /// The body has an odd number of wire bytes, so a pair is cut.
    Odd,
    /// The frame is longer than the receiver buffer.
    TooLong,
    /// A body byte is in no table row, or not in the row the first body byte named.
    BadRow,
    /// The length byte does not match the decoded count, or a report has the wrong data length.
    BadLength,
    /// The checksum does not match the wire bytes before it.
    BadChecksum,
    /// A key report names a usage the keyboard page does not define.
    BadUsage,
}

/// One frame decoded: its type byte and its data, which is the decoded bytes between the length
/// byte and the checksum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub kind: u8,
    pub data: &'a [u8],
}

/// The row a wire value sits in, or `None` when no row holds it.
fn row_of(value: u8) -> Option<usize> {
    TABLE
        .chunks(ROW_LENGTH)
        .take(ROWS)
        .position(|row| row.contains(&value))
}

/// The position of a wire value within its row.
fn index_in(row: usize, value: u8) -> Option<u8> {
    TABLE[row * ROW_LENGTH..(row + 1) * ROW_LENGTH]
        .iter()
        .position(|&byte| byte == value)
        .map(|index| index as u8)
}

/// Decodes one frame. `wire` is the start byte through the last body byte, without the preamble
/// and the end byte. The decoded bytes are written into `decoded`, and the frame borrows them.
pub fn parse<'a>(wire: &[u8], decoded: &'a mut [u8; MAX_DECODED]) -> Result<Frame<'a>, Refusal> {
    if wire.len() > MAX_WIRE {
        return Err(Refusal::TooLong);
    }
    let body = wire.get(2..).ok_or(Refusal::Short)?;
    if body.len() % 2 != 0 {
        return Err(Refusal::Odd);
    }
    let count = body.len() / 2;
    if count < 2 {
        return Err(Refusal::Short);
    }
    let row = row_of(body[0]).ok_or(Refusal::BadRow)?;
    let (pairs, _) = body.as_chunks::<2>();
    for (slot, pair) in decoded.iter_mut().zip(pairs).take(count) {
        let high = index_in(row, pair[0]).ok_or(Refusal::BadRow)?;
        let low = index_in(row, pair[1]).ok_or(Refusal::BadRow)?;
        *slot = ((15 - high) << 4) | (15 - low);
    }
    let decoded = &decoded[..count];
    if usize::from(decoded[0]) + 2 != count {
        return Err(Refusal::BadLength);
    }
    let sum = wire[..wire.len() - 2]
        .iter()
        .fold(0u8, |sum, &byte| sum.wrapping_add(byte));
    if sum != decoded[count - 1] {
        return Err(Refusal::BadChecksum);
    }
    Ok(Frame {
        kind: wire[1],
        data: &decoded[1..count - 1],
    })
}

/// Collects wire bytes into frames. The preamble is skipped, a start byte opens a frame and the end
/// byte closes it. A frame that outgrows the buffer is dropped, and the stream waits for the next
/// start byte.
#[derive(Debug)]
pub struct Stream {
    wire: [u8; MAX_WIRE],
    length: usize,
    open: bool,
}

/// What one byte did to the stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<'a> {
    /// The byte was consumed and no frame ended.
    Pending,
    /// A frame ended. The wire bytes are the start byte through the last body byte.
    Complete(&'a [u8]),
    /// The open frame outgrew the buffer and was dropped.
    Overrun,
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            wire: [0; MAX_WIRE],
            length: 0,
            open: false,
        }
    }
}

impl Stream {
    pub fn push(&mut self, byte: u8) -> Step<'_> {
        if byte == PREAMBLE {
            return Step::Pending;
        }
        if START.contains(&byte) {
            self.open = true;
            self.wire[0] = byte;
            self.length = 1;
            return Step::Pending;
        }
        if !self.open {
            return Step::Pending;
        }
        if byte == END {
            self.open = false;
            return Step::Complete(&self.wire[..self.length]);
        }
        if self.length == MAX_WIRE {
            self.open = false;
            return Step::Overrun;
        }
        self.wire[self.length] = byte;
        self.length += 1;
        Step::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::iter;

    fn code(byte: u8, row: usize) -> [u8; 2] {
        [
            TABLE[row * ROW_LENGTH + usize::from((byte >> 4) ^ 0xF)],
            TABLE[row * ROW_LENGTH + usize::from((byte & 0xF) ^ 0xF)],
        ]
    }

    /// The wire form of a frame: start byte, type, the coded payload and the coded checksum, which
    /// is the low byte of the sum of the wire bytes before it.
    fn frame(kind: u8, payload: &[u8], row: usize) -> Vec<u8> {
        let mut wire = vec![START[0], kind];
        for &byte in payload {
            wire.extend(code(byte, row));
        }
        let sum = wire.iter().fold(0u8, |sum, &byte| sum.wrapping_add(byte));
        wire.extend(code(sum, row));
        wire
    }

    /// A key report payload: the length byte seven, the modifier byte and six usages.
    fn key_payload(modifiers: u8, keys: [u8; 6]) -> [u8; 8] {
        [
            7, modifiers, keys[0], keys[1], keys[2], keys[3], keys[4], keys[5],
        ]
    }

    #[test]
    fn a_key_report_frame_decodes_to_its_type_and_its_data_in_every_row() {
        let payload = key_payload(0x02, [0x04, 0x05, 0, 0, 0, 0]);
        for row in 0..8 {
            let wire = frame(0x61, &payload, row);
            let mut decoded = [0u8; MAX_DECODED];
            let parsed = parse(&wire, &mut decoded).expect("a well-formed frame parses");
            assert_eq!(parsed.kind, 0x61, "row {row}");
            assert_eq!(parsed.data, &payload[1..], "row {row}");
        }
    }

    #[test]
    fn a_body_value_outside_the_named_row_is_refused_as_a_bad_row() {
        let mut wire = frame(0x61, &key_payload(0, [4, 0, 0, 0, 0, 0]), 2);
        wire[3] = TABLE[5 * ROW_LENGTH];
        let mut decoded = [0u8; MAX_DECODED];
        assert_eq!(parse(&wire, &mut decoded), Err(Refusal::BadRow));
    }

    #[test]
    fn a_first_body_byte_no_row_holds_is_refused_as_a_bad_row() {
        let mut wire = frame(0x61, &key_payload(0, [4, 0, 0, 0, 0, 0]), 0);
        wire[2] = END;
        let mut decoded = [0u8; MAX_DECODED];
        assert_eq!(parse(&wire, &mut decoded), Err(Refusal::BadRow));
    }

    #[test]
    fn a_length_byte_that_disagrees_with_the_decoded_count_is_refused_as_a_bad_length() {
        let mut bad = key_payload(0, [4, 0, 0, 0, 0, 0]);
        bad[0] = 6;
        let wire = frame(0x61, &bad, 1);
        let mut decoded = [0u8; MAX_DECODED];
        assert_eq!(parse(&wire, &mut decoded), Err(Refusal::BadLength));
    }

    #[test]
    fn a_body_value_changed_within_its_row_is_refused_as_a_bad_checksum() {
        let mut wire = frame(0x61, &key_payload(0, [4, 0, 0, 0, 0, 0]), 3);
        let row = &TABLE[3 * ROW_LENGTH..4 * ROW_LENGTH];
        let current = wire[4];
        wire[4] = *row
            .iter()
            .find(|&&value| value != current)
            .expect("a row has many values");
        let mut decoded = [0u8; MAX_DECODED];
        assert_eq!(parse(&wire, &mut decoded), Err(Refusal::BadChecksum));
    }

    #[test]
    fn a_body_with_a_cut_pair_or_no_pair_at_all_is_refused() {
        let wire = frame(0x61, &key_payload(0, [0; 6]), 0);
        let mut decoded = [0u8; MAX_DECODED];
        assert_eq!(
            parse(&wire[..wire.len() - 1], &mut decoded),
            Err(Refusal::Odd)
        );
        assert_eq!(parse(&wire[..4], &mut decoded), Err(Refusal::Short));
    }

    #[test]
    fn the_stream_skips_preamble_and_outside_bytes_and_completes_at_the_end_byte() {
        let wire = frame(0x61, &key_payload(0, [4, 0, 0, 0, 0, 0]), 4);
        let mut stream = Stream::default();
        assert_eq!(stream.push(PREAMBLE), Step::Pending);
        assert_eq!(stream.push(0x99), Step::Pending);
        let mut complete = None;
        for &byte in wire.iter().chain(iter::once(&END)) {
            if let Step::Complete(bytes) = stream.push(byte) {
                complete = Some(bytes.to_vec());
            }
        }
        assert_eq!(complete, Some(wire));
    }

    #[test]
    fn a_frame_that_outgrows_the_buffer_is_dropped_and_the_next_frame_parses() {
        let mut stream = Stream::default();
        assert_eq!(stream.push(START[0]), Step::Pending);
        let overran = (0..MAX_WIRE).any(|_| stream.push(TABLE[0]) == Step::Overrun);
        assert!(overran);
        let wire = frame(0x61, &key_payload(0, [4, 0, 0, 0, 0, 0]), 0);
        let complete = wire
            .iter()
            .chain(iter::once(&END))
            .any(|&byte| matches!(stream.push(byte), Step::Complete(_)));
        assert!(complete);
    }
}
