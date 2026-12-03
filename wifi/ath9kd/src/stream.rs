use crate::error::Error;

pub const TX_TAG: u16 = 0x697E;
pub const RX_TAG: u16 = 0x4E00;
pub const HEADER_BYTES: usize = 4;
pub const MAX_PACKET: usize = 4096;
pub const RX_TRANSFER: usize = 16384;
const ALIGN: usize = 4;

pub fn frame(packet: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let total = HEADER_BYTES + packet.len();
    if packet.len() > u16::MAX as usize || out.len() < total {
        return Err(Error::TooLong);
    }
    out[0..2].copy_from_slice(&(packet.len() as u16).to_le_bytes());
    out[2..4].copy_from_slice(&TX_TAG.to_le_bytes());
    out[HEADER_BYTES..total].copy_from_slice(packet);
    Ok(total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Header { filled: usize },
    Body { length: usize, filled: usize },
    Padding { left: usize },
}

pub struct Deframer {
    state: State,
    header: [u8; HEADER_BYTES],
    packet: [u8; MAX_PACKET],
}

impl Deframer {
    pub const fn new() -> Self {
        Self {
            state: State::Header { filled: 0 },
            header: [0; HEADER_BYTES],
            packet: [0; MAX_PACKET],
        }
    }

    fn reset(&mut self) {
        self.state = State::Header { filled: 0 };
    }

    pub fn push<F: FnMut(&[u8])>(&mut self, mut chunk: &[u8], mut emit: F) -> Result<(), Error> {
        while !chunk.is_empty() {
            match self.state {
                State::Header { filled } => {
                    let take = (HEADER_BYTES - filled).min(chunk.len());
                    self.header[filled..filled + take].copy_from_slice(&chunk[..take]);
                    chunk = &chunk[take..];
                    if filled + take < HEADER_BYTES {
                        self.state = State::Header {
                            filled: filled + take,
                        };
                        continue;
                    }
                    let length = usize::from(u16::from_le_bytes([self.header[0], self.header[1]]));
                    let tag = u16::from_le_bytes([self.header[2], self.header[3]]);
                    if tag != RX_TAG {
                        self.reset();
                        return Err(Error::Malformed);
                    }
                    self.state = if length == 0 {
                        State::Header { filled: 0 }
                    } else {
                        State::Body { length, filled: 0 }
                    };
                }
                State::Body { length, filled } => {
                    let take = (length - filled).min(chunk.len());
                    if length <= MAX_PACKET {
                        self.packet[filled..filled + take].copy_from_slice(&chunk[..take]);
                    }
                    chunk = &chunk[take..];
                    if filled + take < length {
                        self.state = State::Body {
                            length,
                            filled: filled + take,
                        };
                        continue;
                    }
                    if length <= MAX_PACKET {
                        emit(&self.packet[..length]);
                    }
                    let pad = (ALIGN - length % ALIGN) % ALIGN;
                    self.state = if pad == 0 {
                        State::Header { filled: 0 }
                    } else {
                        State::Padding { left: pad }
                    };
                }
                State::Padding { left } => {
                    let take = left.min(chunk.len());
                    chunk = &chunk[take..];
                    self.state = if left == take {
                        State::Header { filled: 0 }
                    } else {
                        State::Padding { left: left - take }
                    };
                }
            }
        }
        Ok(())
    }
}

impl Default for Deframer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn stream_of(packets: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for packet in packets {
            out.extend_from_slice(&(packet.len() as u16).to_le_bytes());
            out.extend_from_slice(&RX_TAG.to_le_bytes());
            out.extend_from_slice(packet);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out
    }

    fn collect(deframer: &mut Deframer, chunk: &[u8]) -> (Vec<Vec<u8>>, Result<(), Error>) {
        let mut seen = Vec::new();
        let result = deframer.push(chunk, |packet| seen.push(packet.to_vec()));
        (seen, result)
    }

    #[test]
    fn transmit_packet_larger_than_the_output_buffer_is_refused() {
        let mut out = [0u8; 4];
        assert_eq!(frame(&[0; 8], &mut out), Err(Error::TooLong));
    }

    #[test]
    fn packets_in_one_transfer_are_separated_and_padding_is_skipped() {
        let bytes = stream_of(&[&[1; 5], &[2; 8], &[3; 1]]);
        let mut deframer = Deframer::new();
        let (seen, result) = collect(&mut deframer, &bytes);
        assert_eq!(result, Ok(()));
        assert_eq!(seen, [vec![1; 5], vec![2; 8], vec![3; 1]]);
    }

    #[test]
    fn any_split_of_the_stream_yields_the_same_packets() {
        let bytes = stream_of(&[&[7; 13], &[8; 4], &[9; 30]]);
        for cut in 0..=bytes.len() {
            let mut deframer = Deframer::new();
            let (mut seen, first) = collect(&mut deframer, &bytes[..cut]);
            let (rest, second) = collect(&mut deframer, &bytes[cut..]);
            seen.extend(rest);
            assert_eq!((first, second), (Ok(()), Ok(())));
            assert_eq!(seen, [vec![7; 13], vec![8; 4], vec![9; 30]], "cut {cut}");
        }
    }

    #[test]
    fn wrong_tag_drops_the_transfer_and_the_next_transfer_resynchronises() {
        let mut bytes = stream_of(&[&[1; 4]]);
        bytes[2] ^= 0xFF;
        bytes.extend_from_slice(&stream_of(&[&[2; 4]]));
        let mut deframer = Deframer::new();
        let (seen, result) = collect(&mut deframer, &bytes);
        assert_eq!(result, Err(Error::Malformed));
        assert!(seen.is_empty());
        let (seen, result) = collect(&mut deframer, &stream_of(&[&[3; 4]]));
        assert_eq!(result, Ok(()));
        assert_eq!(seen, [vec![3; 4]]);
    }

    #[test]
    fn packet_larger_than_the_buffer_is_skipped_without_losing_sync() {
        let big = vec![0xAA; 5000];
        let bytes = stream_of(&[&big, &[4; 4]]);
        let mut deframer = Deframer::new();
        let (seen, result) = collect(&mut deframer, &bytes);
        assert_eq!(result, Ok(()));
        assert_eq!(seen, [vec![4; 4]]);
    }

    #[test]
    fn zero_length_packet_is_ignored() {
        let bytes = stream_of(&[&[], &[1; 4]]);
        let mut deframer = Deframer::new();
        let (seen, _) = collect(&mut deframer, &bytes);
        assert_eq!(seen, [vec![1; 4]]);
    }
}
