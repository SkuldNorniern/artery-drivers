#![cfg_attr(not(test), no_std)]

//! The request and reply format between an SPMI client and `spmid`. A request names a register and
//! never a slave: the slave comes from the badge the kernel stamps on the client's endpoint, so a
//! client cannot address another slave by writing a different id.

pub const MAX_ACCESS_BYTES: usize = 64;
pub const REQUEST_HEADER_BYTES: usize = 4;
pub const REPLY_HEADER_BYTES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    ReadReg = 1,
    WriteReg = 2,
    ReadExtReg = 3,
    WriteExtReg = 4,
}

impl Op {
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::ReadReg),
            2 => Some(Self::WriteReg),
            3 => Some(Self::ReadExtReg),
            4 => Some(Self::WriteExtReg),
            _ => None,
        }
    }

    const fn is_write(self) -> bool {
        matches!(self, Self::WriteReg | Self::WriteExtReg)
    }

    const fn is_extended(self) -> bool {
        matches!(self, Self::ReadExtReg | Self::WriteExtReg)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub op: Op,
    pub addr: u16,
    pub len: u8,
    pub data: &'a [u8],
}

impl<'a> Request<'a> {
    /// The request as bytes: a header, then the bytes to write. `None` when the request does not
    /// fit `out` or does not describe a transfer the protocol allows.
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if !self.is_valid() {
            return None;
        }
        let total = REQUEST_HEADER_BYTES + self.data.len();
        let slot = out.get_mut(..total)?;
        slot[0] = self.op as u8;
        slot[1] = self.len;
        slot[2..4].copy_from_slice(&self.addr.to_le_bytes());
        slot[REQUEST_HEADER_BYTES..].copy_from_slice(self.data);
        Some(total)
    }

    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..REQUEST_HEADER_BYTES)?;
        let op = Op::from_code(header[0])?;
        let len = header[1];
        let addr = u16::from_le_bytes([header[2], header[3]]);
        let data = &bytes[REQUEST_HEADER_BYTES..];
        let request = Self {
            op,
            addr,
            len,
            data,
        };
        request.is_valid().then_some(request)
    }

    fn is_valid(&self) -> bool {
        let length = usize::from(self.len);
        if length == 0 || length > MAX_ACCESS_BYTES {
            return false;
        }
        if !self.op.is_extended() && self.addr > u16::from(u8::MAX) {
            return false;
        }
        if self.op.is_write() {
            self.data.len() == length
        } else {
            self.data.is_empty()
        }
    }
}

/// The result of a transfer. Each code is stable on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Status {
    Ok = 0,
    /// The request is not one the protocol allows, or the client has no slave to address.
    Refused = 22,
    /// The bus did not answer within its deadline.
    Timeout = 110,
    /// The slave did not acknowledge.
    NoAck = 121,
    /// The master could not start: a fact it needs is not verified on this board.
    Unverified = 95,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply<'a> {
    pub status: Status,
    pub data: &'a [u8],
}

impl<'a> Reply<'a> {
    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let total = REPLY_HEADER_BYTES + self.data.len();
        let slot = out.get_mut(..total)?;
        slot[..REPLY_HEADER_BYTES].copy_from_slice(&(self.status as i32).to_le_bytes());
        slot[REPLY_HEADER_BYTES..].copy_from_slice(self.data);
        Some(total)
    }

    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let header = bytes.get(..REPLY_HEADER_BYTES)?;
        let status = match i32::from_le_bytes([header[0], header[1], header[2], header[3]]) {
            0 => Status::Ok,
            22 => Status::Refused,
            110 => Status::Timeout,
            121 => Status::NoAck,
            95 => Status::Unverified,
            _ => return None,
        };
        Some(Self {
            status,
            data: &bytes[REPLY_HEADER_BYTES..],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_request_round_trips_with_its_data() {
        let data = [0xA1, 0xB2];
        let request = Request {
            op: Op::WriteReg,
            addr: 0x2A,
            len: 2,
            data: &data,
        };
        let mut wire = [0u8; 16];
        let written = request.encode(&mut wire).expect("the request fits");
        assert_eq!(Request::decode(&wire[..written]), Some(request));
    }

    #[test]
    fn an_extended_read_takes_a_sixteen_bit_address_a_plain_read_does_not() {
        let extended = Request {
            op: Op::ReadExtReg,
            addr: 0x1234,
            len: 1,
            data: &[],
        };
        let mut wire = [0u8; 8];
        let written = extended
            .encode(&mut wire)
            .expect("an extended read encodes");
        assert_eq!(Request::decode(&wire[..written]), Some(extended));

        let plain = Request {
            op: Op::ReadReg,
            addr: 0x1234,
            len: 1,
            data: &[],
        };
        assert_eq!(plain.encode(&mut wire), None);
    }

    #[test]
    fn a_request_longer_than_one_transfer_is_refused_on_both_sides() {
        let long = [0u8; MAX_ACCESS_BYTES + 1];
        let request = Request {
            op: Op::WriteExtReg,
            addr: 0,
            len: long.len() as u8,
            data: &long,
        };
        let mut wire = [0u8; 256];
        assert_eq!(request.encode(&mut wire), None);

        let mut header = [0u8; REQUEST_HEADER_BYTES];
        header[0] = Op::ReadExtReg as u8;
        header[1] = (MAX_ACCESS_BYTES + 1) as u8;
        assert_eq!(Request::decode(&header), None);
    }

    #[test]
    fn a_write_whose_data_disagrees_with_its_length_is_refused() {
        let request = Request {
            op: Op::WriteReg,
            addr: 0x10,
            len: 3,
            data: &[1, 2],
        };
        let mut wire = [0u8; 16];
        assert_eq!(request.encode(&mut wire), None);
    }

    #[test]
    fn a_reply_round_trips_its_status_and_data() {
        let reply = Reply {
            status: Status::NoAck,
            data: &[],
        };
        let mut wire = [0u8; 8];
        let written = reply.encode(&mut wire).expect("a reply encodes");
        assert_eq!(Reply::decode(&wire[..written]), Some(reply));
    }
}
