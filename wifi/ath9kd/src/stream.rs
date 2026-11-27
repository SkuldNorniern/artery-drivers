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
