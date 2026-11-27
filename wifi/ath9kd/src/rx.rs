use crate::error::Error;
use crate::htc;

pub const STATUS_BYTES: usize = 40;
const STATUS_ERROR_CRC: u8 = 0x01;
const STATUS_ERROR_PHY: u8 = 0x02;
const STATUS_ERROR_DECRYPT: u8 = 0x08;
const STATUS_ERROR_MIC: u8 = 0x10;
const KEY_INVALID: u8 = 0xFF;
const MINIMUM_FRAME: usize = 10;
const FRAME_CONTROL_TYPE: u8 = 0x0C;
const FRAME_CONTROL_DATA: u8 = 0x08;
const FRAME_CONTROL_SUBTYPE_QOS: u8 = 0x80;
const FLAGS_TO_DS: u8 = 0x01;
const FLAGS_FROM_DS: u8 = 0x02;
const FLAGS_ORDER: u8 = 0x80;
const FLAGS_PROTECTED: u8 = 0x40;
const HEADER_BYTES: usize = 24;
const ADDRESS_BYTES: usize = 6;
const QOS_BYTES: usize = 2;
const HT_CONTROL_BYTES: usize = 4;
const CCMP_HEADER: usize = 8;
const CCMP_MIC: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub rssi: i8,
    pub crc_error: bool,
    pub decrypted: bool,
    pub key_error: bool,
}

pub fn header_length(frame: &[u8]) -> Option<usize> {
    let control = *frame.first()?;
    let flags = *frame.get(1)?;
    if control & FRAME_CONTROL_TYPE != FRAME_CONTROL_DATA {
        return Some(HEADER_BYTES);
    }
    let mut length = HEADER_BYTES;
    if flags & (FLAGS_TO_DS | FLAGS_FROM_DS) == FLAGS_TO_DS | FLAGS_FROM_DS {
        length += ADDRESS_BYTES;
    }
    if control & FRAME_CONTROL_SUBTYPE_QOS != 0 {
        length += QOS_BYTES;
        if flags & FLAGS_ORDER != 0 {
            length += HT_CONTROL_BYTES;
        }
    }
    Some(length)
}

pub fn parse<'f>(payload: &[u8], frame: &'f mut [u8]) -> Result<Option<(Status, &'f [u8])>, Error> {
    if payload.len() < STATUS_BYTES {
        return Err(Error::Malformed);
    }
    let length = usize::from(u16::from_be_bytes([payload[8], payload[9]]));
    if length != payload.len() - STATUS_BYTES {
        return Err(Error::Malformed);
    }
    let errors = payload[10];
    if errors & STATUS_ERROR_PHY != 0 || length < MINIMUM_FRAME {
        return Ok(None);
    }
    let key = payload[19];
    let key_error = errors & (STATUS_ERROR_DECRYPT | STATUS_ERROR_MIC) != 0;
    let decrypted = key != KEY_INVALID && !key_error;
    let body = &payload[STATUS_BYTES..];
    if frame.len() < body.len() {
        return Err(Error::TooLong);
    }
    let header = header_length(body).ok_or(Error::Malformed)?;
    let pad = header & 3;
    let mut size = body.len();
    if pad != 0 && size >= header + pad + 4 {
        frame[..header].copy_from_slice(&body[..header]);
        frame[header..size - pad].copy_from_slice(&body[header + pad..]);
        size -= pad;
    } else {
        frame[..size].copy_from_slice(body);
    }
    if decrypted && frame[1] & FLAGS_PROTECTED != 0 && size >= header + CCMP_HEADER + CCMP_MIC {
        frame.copy_within(header + CCMP_HEADER..size - CCMP_MIC, header);
        size -= CCMP_HEADER + CCMP_MIC;
        frame[1] &= !FLAGS_PROTECTED;
    }
    let status = Status {
        rssi: payload[12] as i8,
        crc_error: errors & STATUS_ERROR_CRC != 0,
        decrypted,
        key_error,
    };
    Ok(Some((status, &frame[..size])))
}

pub fn from_htc<'f>(
    htc_frame: &[u8],
    frame: &'f mut [u8],
    endpoints: &[u8],
) -> Result<Option<(Status, &'f [u8])>, Error> {
    let decoded = htc::decode(htc_frame)?;
    if !endpoints.contains(&decoded.endpoint) {
        return Ok(None);
    }
    parse(decoded.payload, frame)
}
