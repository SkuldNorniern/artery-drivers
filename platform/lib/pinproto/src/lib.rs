#![cfg_attr(not(test), no_std)]

//! The request and reply format between a pin client and `pinctrld`. A request names a pin by its
//! device tree name (`GPIO26`), the operation and one value byte. The client's identity comes from
//! the badge the kernel stamps on its endpoint, so a request carries no identity of its own.

pub mod client;

/// The longest pin name a request carries, the device tree name of a pin.
pub const MAX_PIN_NAME: usize = 8;
/// The bytes of a request with the longest pin name: op, name length, name, value.
pub const MAX_REQUEST_BYTES: usize = 3 + MAX_PIN_NAME;
pub const REPLY_BYTES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// Reports whether pinctrld holds known facts for the pin's field of the value's kind.
    Query = 1,
    /// Selects the mux mode of the pin. The value is the mode, zero to fifteen.
    Mode = 2,
    /// Sets the pin's direction. The value is zero for input and one for output.
    Direction = 3,
    /// Reads the pin's input level. The reply value is zero or one.
    Read = 4,
    /// Drives an output pin. The value is zero for low and one for high.
    Write = 5,
    /// Sets the pin's pull. The value is zero for none, one for up and two for down.
    Pull = 6,
}

impl Op {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Query),
            2 => Some(Self::Mode),
            3 => Some(Self::Direction),
            4 => Some(Self::Read),
            5 => Some(Self::Write),
            6 => Some(Self::Pull),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub op: Op,
    pub pin: &'a [u8],
    pub value: u8,
}

impl Request<'_> {
    /// Writes the request into `out` and returns its length. A pin name longer than
    /// `MAX_PIN_NAME` is not a request, so `None` is returned for it.
    pub fn encode(&self, out: &mut [u8; MAX_REQUEST_BYTES]) -> Option<usize> {
        if self.pin.is_empty() || self.pin.len() > MAX_PIN_NAME {
            return None;
        }
        let length = 3 + self.pin.len();
        out[0] = self.op as u8;
        out[1] = self.pin.len() as u8;
        out[2..2 + self.pin.len()].copy_from_slice(self.pin);
        out[length - 1] = self.value;
        Some(length)
    }
}

/// Reads a request from its bytes. The pin name borrows from `bytes`.
pub fn decode(bytes: &[u8]) -> Option<Request<'_>> {
    let [op, name_length, rest @ ..] = bytes else {
        return None;
    };
    let name_length = usize::from(*name_length);
    if name_length == 0 || name_length > MAX_PIN_NAME || rest.len() != name_length + 1 {
        return None;
    }
    let (pin, value) = rest.split_at(name_length);
    Some(Request {
        op: Op::from_code(*op)?,
        pin,
        value: value[0],
    })
}

/// The answer to a request. Each code is stable on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    /// The field is in the requested state, or a query found its facts known.
    Ok = 0,
    /// The pin's register facts for the field are not known, so pinctrld does not touch it.
    NotProven = 1,
    /// The name names no pin in pinctrld's table.
    UnknownPin = 2,
    /// The endpoint carries no client badge, or the badge names no client.
    ClientUnknown = 3,
    /// The client's grant does not cover this pin.
    NotGranted = 4,
    /// The bytes are not a pin request, or the value is out of range for the operation.
    Malformed = 5,
    /// pinctrld holds no register window for the field's block in this build.
    WindowNotGranted = 6,
}

impl Status {
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Ok),
            1 => Some(Self::NotProven),
            2 => Some(Self::UnknownPin),
            3 => Some(Self::ClientUnknown),
            4 => Some(Self::NotGranted),
            5 => Some(Self::Malformed),
            6 => Some(Self::WindowNotGranted),
            _ => None,
        }
    }

    pub const fn reason(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NotProven => "pin register facts not proven",
            Self::UnknownPin => "unknown pin",
            Self::ClientUnknown => "client badge missing",
            Self::NotGranted => "pin not granted to this client",
            Self::Malformed => "malformed pin request",
            Self::WindowNotGranted => "pin register window not granted to pinctrld",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub value: u8,
}

impl Reply {
    pub const fn encode(self) -> [u8; REPLY_BYTES] {
        [self.status as u8, self.value]
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let [status, value] = *bytes else {
            return None;
        };
        Some(Self {
            status: Status::from_code(status)?,
            value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(request: Request<'_>) -> ([u8; MAX_REQUEST_BYTES], usize) {
        let mut out = [0u8; MAX_REQUEST_BYTES];
        let length = request.encode(&mut out).expect("a short name encodes");
        (out, length)
    }

    #[test]
    fn a_request_decodes_to_the_pin_and_value_it_was_encoded_from() {
        let request = Request {
            op: Op::Mode,
            pin: b"GPIO181",
            value: 2,
        };
        let (out, length) = encoded(request);
        assert_eq!(decode(&out[..length]), Some(request));
    }

    #[test]
    fn a_request_with_a_name_longer_than_its_length_byte_is_refused() {
        let (out, length) = encoded(Request {
            op: Op::Read,
            pin: b"GPIO26",
            value: 0,
        });
        assert_eq!(decode(&out[..length - 1]), None);
        assert_eq!(decode(&[out[..length].as_ref(), &[0]].concat()), None);
    }

    #[test]
    fn a_request_with_an_unknown_op_or_an_empty_name_is_refused() {
        assert_eq!(decode(&[9, 1, b'x', 0]), None);
        assert_eq!(decode(&[Op::Read as u8, 0, 0]), None);
    }

    #[test]
    fn a_name_longer_than_the_wire_allows_is_not_encoded() {
        let mut out = [0u8; MAX_REQUEST_BYTES];
        let request = Request {
            op: Op::Query,
            pin: b"GPIO18011",
            value: 0,
        };
        assert_eq!(request.encode(&mut out), None);
    }

    #[test]
    fn every_status_survives_its_wire_code() {
        for code in 0..=u8::MAX {
            if let Some(status) = Status::from_code(code) {
                assert_eq!(status as u8, code);
                let reply = Reply { status, value: 1 };
                assert_eq!(Reply::decode(&reply.encode()), Some(reply));
            }
        }
    }

    #[test]
    fn a_reply_of_the_wrong_length_is_refused() {
        assert_eq!(Reply::decode(&[0]), None);
        assert_eq!(Reply::decode(&[0, 0, 0]), None);
    }
}
