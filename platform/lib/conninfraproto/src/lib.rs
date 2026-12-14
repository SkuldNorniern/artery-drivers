#![cfg_attr(not(test), no_std)]

//! The request and reply format between a conninfra client (the Wi-Fi driver, the Bluetooth driver)
//! and `conninfrad`. A request names one operation. The client is identified by the badge the kernel
//! stamps on its endpoint, so a client cannot claim to be another client by writing a different id.

/// The longest request: the lend code and its slice byte.
pub const REQUEST_BYTES: usize = 2;
pub const REPLY_BYTES: usize = 5;

const CODE_POWER_UP: u8 = 1;
const CODE_POWER_DOWN: u8 = 2;
const CODE_LEND: u8 = 3;

/// A request. Power requests are one byte; a lend request is its code and one slice byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    PowerUp,
    PowerDown,
    /// Derive a child of the owner's region for one client-facing slice, and pass it on the session.
    Lend(Slice),
}

/// A part of the conninfra EMI that `conninfrad` lends to one client. The codes are the wire contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Slice {
    /// The Bluetooth shared-memory ring (BEIF).
    Beif = 1,
    /// The Wi-Fi WFDMA rings.
    Wfdma = 2,
}

impl Slice {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Beif),
            2 => Some(Self::Wfdma),
            _ => None,
        }
    }
}

/// The power-on steps, in the order `conninfrad` runs them. The codes are the wire contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Step {
    Rails = 1,
    Dcxo = 2,
    TcxoSet = 3,
    PowerDomain = 4,
    Sip = 5,
    ADieCheck = 6,
    Lend = 7,
}

impl Step {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Rails),
            2 => Some(Self::Dcxo),
            3 => Some(Self::TcxoSet),
            4 => Some(Self::PowerDomain),
            5 => Some(Self::Sip),
            6 => Some(Self::ADieCheck),
            7 => Some(Self::Lend),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Rails => "rails",
            Self::Dcxo => "dcxo",
            Self::TcxoSet => "tcxo",
            Self::PowerDomain => "power-domain",
            Self::Sip => "sip",
            Self::ADieCheck => "a-die",
            Self::Lend => "lend",
        }
    }
}

/// The result of an operation. Each code is stable on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Status {
    Ok = 0,
    /// A step failed on the bus.
    Bus = 5,
    /// A step did not finish within its deadline.
    Timeout = 110,
    /// A step needs a fact the design note does not have yet.
    Unproven = 95,
    /// The request is not allowed for this client, such as a client table with no free slot.
    Refused = 22,
}

impl Status {
    const fn from_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Ok),
            5 => Some(Self::Bus),
            110 => Some(Self::Timeout),
            95 => Some(Self::Unproven),
            22 => Some(Self::Refused),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    /// The step that failed. `None` when the operation completed.
    pub step: Option<Step>,
}

/// Writes a request. Returns the number of bytes used: one for power, two for a lend.
pub fn encode_request(request: Request, out: &mut [u8]) -> Option<usize> {
    match request {
        Request::PowerUp => write_bytes(out, &[CODE_POWER_UP]),
        Request::PowerDown => write_bytes(out, &[CODE_POWER_DOWN]),
        Request::Lend(slice) => write_bytes(out, &[CODE_LEND, slice as u8]),
    }
}

fn write_bytes(out: &mut [u8], bytes: &[u8]) -> Option<usize> {
    out.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(bytes.len())
}

/// Reads one request. Extra or missing bytes, and an unknown code or slice, are refused, so a
/// malformed request is never acted on.
pub fn decode_request(bytes: &[u8]) -> Option<Request> {
    match bytes {
        [CODE_POWER_UP] => Some(Request::PowerUp),
        [CODE_POWER_DOWN] => Some(Request::PowerDown),
        [CODE_LEND, slice] => Slice::from_code(*slice).map(Request::Lend),
        _ => None,
    }
}

pub fn encode_reply(reply: &Reply, out: &mut [u8]) -> Option<usize> {
    let slot = out.get_mut(..REPLY_BYTES)?;
    slot[..4].copy_from_slice(&(reply.status as i32).to_le_bytes());
    slot[4] = reply.step.map_or(0, |step| step as u8);
    Some(REPLY_BYTES)
}

pub fn decode_reply(bytes: &[u8]) -> Option<Reply> {
    let [a, b, c, d, step] = *bytes else {
        return None;
    };
    let status = Status::from_code(i32::from_le_bytes([a, b, c, d]))?;
    let step = match step {
        0 => None,
        code => Some(Step::from_code(code)?),
    };
    Some(Reply { status, step })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rule: the power-up request is the single byte 1 on the wire. A renumbered code would make an old
    // client power the block down, so the codes are fixed.
    #[test]
    fn power_up_request_is_the_byte_one() {
        let mut out = [0u8; REQUEST_BYTES];
        assert_eq!(encode_request(Request::PowerUp, &mut out), Some(1));
        assert_eq!(out[..1], [1]);
    }

    // Rule: a lend request is the lend code followed by one slice byte, and decodes back to the same
    // slice. A client that asks for the Bluetooth ring must not receive another slice.
    #[test]
    fn lend_request_is_the_code_then_the_slice() {
        let mut out = [0u8; REQUEST_BYTES];
        assert_eq!(
            encode_request(Request::Lend(Slice::Beif), &mut out),
            Some(2)
        );
        assert_eq!(out, [3, 1]);
        assert_eq!(decode_request(&out), Some(Request::Lend(Slice::Beif)));
    }

    // Rule: a request with extra bytes is refused, not read as its first byte. Trailing data is how a
    // second operation could be smuggled past the parser.
    #[test]
    fn request_with_trailing_bytes_is_refused() {
        assert_eq!(decode_request(&[1, 2]), None);
        assert_eq!(decode_request(&[3, 1, 1]), None);
        assert_eq!(decode_request(&[]), None);
    }

    // Rule: a lend for a slice code this build does not have is refused, not mapped to a neighbour.
    #[test]
    fn lend_of_an_unknown_slice_is_refused() {
        assert_eq!(decode_request(&[3, 9]), None);
    }

    // Rule: a refusal at the SIP step encodes the bus status 95 as little-endian and the step code 5.
    // Both are fixed by the wire contract, so a client on another build reads the same refusal.
    #[test]
    fn refusal_at_the_sip_step_has_the_documented_bytes() {
        let reply = Reply {
            status: Status::Unproven,
            step: Some(Step::Sip),
        };
        let mut out = [0u8; REPLY_BYTES];
        assert_eq!(encode_reply(&reply, &mut out), Some(REPLY_BYTES));
        assert_eq!(out, [95, 0, 0, 0, 5]);
        assert_eq!(decode_reply(&out), Some(reply));
    }

    // Rule: a step code that names no step is refused. Accepting it would report a failure at a step
    // this build does not have, which hides the real one.
    #[test]
    fn reply_with_unknown_step_code_is_refused() {
        assert_eq!(decode_reply(&[0, 0, 0, 0, 99]), None);
    }
}
