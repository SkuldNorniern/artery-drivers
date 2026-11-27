use crate::error::Error;
use crate::htc;
use crate::rx::header_length;

pub const MAX_FRAME: usize = 2400;
const TYPE_NORMAL: u8 = 2;
const KEY_CLEAR: u8 = 0;
pub const KEY_AES: u8 = 2;
pub const KEY_INVALID: u8 = 0xFF;
const MANAGEMENT_HEADER: usize = 8;
const DATA_HEADER: usize = 12;
const FRAME_TYPE: u8 = 0x0C;
const FRAME_DATA: u8 = 0x08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Station {
    pub node: u8,
    pub vif: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub management: u8,
    pub data: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Clear,
    Aes(u8),
}

pub fn build(
    frame: &[u8],
    station: Station,
    endpoints: Endpoints,
    key: Key,
    cookie: u8,
    out: &mut [u8],
) -> Result<usize, Error> {
    let header = header_length(frame).ok_or(Error::Malformed)?;
    if frame.len() < header || frame.len() > MAX_FRAME {
        return Err(Error::TooLong);
    }
    let data = frame[0] & FRAME_TYPE == FRAME_DATA;
    let pad = header & 3;
    let prefix = if data { DATA_HEADER } else { MANAGEMENT_HEADER };
    let mut body = [0u8; MAX_FRAME + DATA_HEADER + 4];
    let (key_type, key_index) = match key {
        Key::Clear => (KEY_CLEAR, KEY_INVALID),
        Key::Aes(index) => (KEY_AES, index),
    };
    if data {
        body[0] = TYPE_NORMAL;
        body[1] = station.node;
        body[2] = station.vif;
        body[8] = key_type;
        body[9] = key_index;
        body[10] = cookie;
    } else {
        body[0] = station.node;
        body[1] = station.vif;
        body[4] = key_type;
        body[5] = key_index;
        body[6] = cookie;
    }
    let total = prefix + frame.len() + pad;
    if total > body.len() {
        return Err(Error::TooLong);
    }
    body[prefix..prefix + header].copy_from_slice(&frame[..header]);
    body[prefix + header + pad..total].copy_from_slice(&frame[header..]);
    let endpoint = if data {
        endpoints.data
    } else {
        endpoints.management
    };
    htc::encode(endpoint, &body[..total], out)
}
