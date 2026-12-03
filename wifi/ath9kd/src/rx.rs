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
    ignored: &[u8],
) -> Result<Option<(Status, &'f [u8])>, Error> {
    let decoded = htc::decode(htc_frame)?;
    if ignored.contains(&decoded.endpoint) {
        return Ok(None);
    }
    parse(decoded.payload, frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::fixtures::{management_frame, qos_data_frame};
    use std::vec;
    use std::vec::Vec;

    fn status(errors: u8, key: u8, frame: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; STATUS_BYTES];
        out[8..10].copy_from_slice(&(frame.len() as u16).to_be_bytes());
        out[10] = errors;
        out[12] = (-60i8) as u8;
        out[19] = key;
        out.extend_from_slice(frame);
        out
    }

    fn with_alignment_padding(frame: &[u8]) -> Vec<u8> {
        let mut padded = frame[..26].to_vec();
        padded.extend_from_slice(&[0, 0]);
        padded.extend_from_slice(&frame[26..]);
        padded
    }

    #[test]
    fn management_frame_is_returned_with_its_rssi_and_no_error_flags() {
        let payload = status(0, 0xFF, &management_frame(40));
        let mut buffer = [0u8; 256];
        let (info, frame) = parse(&payload, &mut buffer).expect("parse").expect("frame");
        assert_eq!(frame, &management_frame(40)[..]);
        assert_eq!(info.rssi, -60);
        assert!(!info.decrypted && !info.crc_error && !info.key_error);
    }

    #[test]
    fn length_field_that_disagrees_with_the_payload_is_malformed() {
        let mut payload = status(0, 0xFF, &management_frame(40));
        payload[9] = 39;
        let mut buffer = [0u8; 256];
        assert_eq!(
            parse(&payload, &mut buffer).map(|_| ()),
            Err(Error::Malformed)
        );
        assert_eq!(
            parse(&payload[..10], &mut buffer).map(|_| ()),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn phy_errors_and_frames_shorter_than_an_ieee_802_11_ack_are_dropped() {
        let mut buffer = [0u8; 256];
        assert_eq!(
            parse(&status(0x02, 0xFF, &management_frame(40)), &mut buffer),
            Ok(None)
        );
        assert_eq!(parse(&status(0, 0xFF, &[0x80; 9]), &mut buffer), Ok(None));
    }

    #[test]
    fn crc_error_is_reported_on_the_status_instead_of_hiding_the_frame() {
        let mut buffer = [0u8; 256];
        let (info, _) = parse(&status(0x01, 0xFF, &management_frame(30)), &mut buffer)
            .expect("parse")
            .expect("frame");
        assert!(info.crc_error);
    }

    #[test]
    fn alignment_padding_after_the_qos_header_is_removed() {
        let plain = qos_data_frame(&[9; 20], false);
        let mut buffer = [0u8; 256];
        let (_, frame) = parse(
            &status(0, 0xFF, &with_alignment_padding(&plain)),
            &mut buffer,
        )
        .expect("parse")
        .expect("frame");
        assert_eq!(frame, &plain[..]);
    }

    #[test]
    fn ccmp_header_and_mic_are_removed_and_protected_flag_cleared_on_hardware_decrypt() {
        let mut body = vec![0xEE; 8];
        body.extend_from_slice(&[7; 20]);
        body.extend_from_slice(&[0xDD; 8]);
        let sealed = qos_data_frame(&body, true);
        let mut buffer = [0u8; 256];
        let (info, frame) = parse(&status(0, 3, &with_alignment_padding(&sealed)), &mut buffer)
            .expect("parse")
            .expect("frame");
        assert!(info.decrypted);
        assert_eq!(frame, &qos_data_frame(&[7; 20], false)[..]);
    }

    #[test]
    fn decrypt_failure_keeps_the_frame_sealed_and_sets_the_key_error() {
        let sealed = qos_data_frame(&[1; 40], true);
        let mut buffer = [0u8; 256];
        let (info, frame) = parse(
            &status(0x08, 3, &with_alignment_padding(&sealed)),
            &mut buffer,
        )
        .expect("parse")
        .expect("frame");
        assert!(info.key_error && !info.decrypted);
        assert_eq!(frame.len(), sealed.len());
    }

    #[test]
    fn htc_frames_from_endpoints_outside_the_list_are_ignored() {
        let payload = status(0, 0xFF, &management_frame(40));
        let mut with_trailer = payload.clone();
        with_trailer.extend_from_slice(&[1, 2, 3, 4]);
        let mut htc_frame = vec![5, 2];
        htc_frame.extend_from_slice(&(with_trailer.len() as u16).to_be_bytes());
        htc_frame.extend_from_slice(&[4, 0, 0, 0]);
        htc_frame.extend_from_slice(&with_trailer);
        let mut buffer = [0u8; 256];
        assert!(
            from_htc(&htc_frame, &mut buffer, &[0, 6])
                .expect("parse")
                .is_some()
        );
        assert_eq!(from_htc(&htc_frame, &mut buffer, &[5]), Ok(None));
    }
}
