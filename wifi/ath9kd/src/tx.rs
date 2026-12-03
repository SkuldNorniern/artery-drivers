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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{management_frame, qos_data_frame};
    use crate::htc;
    use std::vec;

    const ENDPOINTS: Endpoints = Endpoints {
        management: 4,
        data: 7,
    };
    const STATION: Station = Station { node: 1, vif: 0 };

    #[test]
    fn management_frame_is_sent_on_the_management_endpoint_after_its_header() {
        let mut out = [0u8; 256];
        let frame = management_frame(30);
        let total = build(&frame, STATION, ENDPOINTS, Key::Clear, 9, &mut out).expect("build");
        let decoded = htc::decode(&out[..total]).expect("htc");
        assert_eq!(decoded.endpoint, 4);
        assert_eq!(&decoded.payload[8..], &frame[..]);
    }

    #[test]
    fn data_frame_keeps_its_802_11_header_and_body_around_two_alignment_bytes() {
        let mut out = [0u8; 256];
        let frame = qos_data_frame(&[3; 10], true);
        let total = build(&frame, STATION, ENDPOINTS, Key::Aes(2), 11, &mut out).expect("build");
        let decoded = htc::decode(&out[..total]).expect("htc");
        assert_eq!(decoded.endpoint, 7);
        assert_eq!(&decoded.payload[12..38], &frame[..26]);
        assert_eq!(decoded.payload[38..40], [0, 0]);
        assert_eq!(&decoded.payload[40..], &frame[26..]);
    }

    #[test]
    fn frame_larger_than_max_frame_is_refused_before_building() {
        let mut out = [0u8; 4096];
        let frame = vec![0x80; MAX_FRAME + 1];
        assert_eq!(
            build(&frame, STATION, ENDPOINTS, Key::Clear, 0, &mut out),
            Err(Error::TooLong)
        );
    }
}
