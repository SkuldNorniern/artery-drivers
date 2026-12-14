#![cfg_attr(not(test), no_std)]

//! The request and reply format between a conninfra client (the Wi-Fi driver, later Bluetooth) and
//! `conninfrad`. A request names an operation only. The client is identified by the badge the kernel
//! stamps on its endpoint, so a client cannot claim to be another client by writing a different id.

pub const REQUEST_BYTES: usize = 1;
pub const REPLY_BYTES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    PowerUp = 1,
    PowerDown = 2,
}

impl Op {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::PowerUp),
            2 => Some(Self::PowerDown),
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

pub fn encode_request(op: Op, out: &mut [u8]) -> Option<usize> {
    let slot = out.get_mut(..REQUEST_BYTES)?;
    slot[0] = op as u8;
    Some(REQUEST_BYTES)
}

/// Reads one request. Extra or missing bytes are refused, so a malformed request is never acted on.
pub fn decode_request(bytes: &[u8]) -> Option<Op> {
    match bytes {
        [code] => Op::from_code(*code),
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

    // Rule: the power-up request is the single byte 1 on the wire. A renumbered op would make an old
    // client power the block down, so the op codes are fixed.
    #[test]
    fn power_up_request_is_the_byte_one() {
        let mut out = [0u8; REQUEST_BYTES];
        assert_eq!(encode_request(Op::PowerUp, &mut out), Some(1));
        assert_eq!(out, [1]);
    }

    // Rule: a request with extra bytes is refused, not read as its first byte. Trailing data is how a
    // second operation could be smuggled past the parser.
    #[test]
    fn request_with_trailing_bytes_is_refused() {
        assert_eq!(decode_request(&[1, 2]), None);
        assert_eq!(decode_request(&[]), None);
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
