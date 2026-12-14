#![cfg_attr(not(test), no_std)]

//! The request and reply format between a clock client and `clockd`. A request names a gate the
//! way the device tree does, by clock bank and index. The client's identity comes from the badge
//! the kernel stamps on its endpoint, so a request carries no identity of its own.

pub const REQUEST_BYTES: usize = 4;
pub const REPLY_BYTES: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Bank {
    /// The top clock controller, `topckgen@10000000`.
    Topckgen = 1,
    /// The always-on peripheral clock controller, `pericfg_ao@11036000`.
    PericfgAo = 2,
    /// The display clock controller, `dispsys-config@14000000`.
    Mmsys = 3,
}

impl Bank {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Topckgen),
            2 => Some(Self::PericfgAo),
            3 => Some(Self::Mmsys),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// Reports whether clockd holds known facts for the gate.
    Query = 1,
    /// Asks clockd to ungate the clock.
    Enable = 2,
    /// Asks clockd to gate the clock again.
    Disable = 3,
}

impl Op {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Query),
            2 => Some(Self::Enable),
            3 => Some(Self::Disable),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub bank: Bank,
    pub index: u16,
}

impl Request {
    pub const fn encode(self) -> [u8; REQUEST_BYTES] {
        let index = self.index.to_le_bytes();
        [self.op as u8, self.bank as u8, index[0], index[1]]
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let [op, bank, low, high] = *bytes else {
            return None;
        };
        Some(Self {
            op: Op::from_code(op)?,
            bank: Bank::from_code(bank)?,
            index: u16::from_le_bytes([low, high]),
        })
    }
}

/// The answer to a request. Each code is stable on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    /// The gate is in the requested state, or a query found its facts known.
    Ok = 0,
    /// The gate's register facts are not known, so clockd does not touch it.
    NotProven = 1,
    /// The bank and index name no gate in clockd's table.
    UnknownGate = 2,
    /// clockd holds no register window for the gate's bank in this build.
    WindowNotGranted = 3,
    /// The bytes are not a clock request.
    Malformed = 4,
    /// The endpoint carries no client badge, so clockd cannot name the client.
    ClientUnknown = 5,
}

impl Status {
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Ok),
            1 => Some(Self::NotProven),
            2 => Some(Self::UnknownGate),
            3 => Some(Self::WindowNotGranted),
            4 => Some(Self::Malformed),
            5 => Some(Self::ClientUnknown),
            _ => None,
        }
    }

    pub const fn reason(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NotProven => "gate facts not proven",
            Self::UnknownGate => "unknown gate",
            Self::WindowNotGranted => "clock register window not granted to clockd",
            Self::Malformed => "malformed clock request",
            Self::ClientUnknown => "client badge missing",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_decodes_to_the_gate_it_was_encoded_from() {
        let request = Request {
            op: Op::Enable,
            bank: Bank::Topckgen,
            index: 239,
        };
        assert_eq!(Request::decode(&request.encode()), Some(request));
    }

    #[test]
    fn a_request_with_a_wrong_length_or_an_unknown_code_is_refused() {
        let good = Request {
            op: Op::Query,
            bank: Bank::PericfgAo,
            index: 21,
        }
        .encode();
        assert_eq!(Request::decode(&good[..3]), None);
        assert_eq!(Request::decode(&[good.as_slice(), &[0]].concat()), None);
        assert_eq!(Request::decode(&[9, good[1], good[2], good[3]]), None);
        assert_eq!(Request::decode(&[good[0], 9, good[2], good[3]]), None);
    }

    #[test]
    fn every_status_survives_its_wire_code() {
        for code in 0..=u8::MAX {
            if let Some(status) = Status::from_code(code) {
                assert_eq!(status as u8, code);
            }
        }
        assert_eq!(
            Status::from_code(Status::ClientUnknown as u8),
            Some(Status::ClientUnknown)
        );
    }
}
