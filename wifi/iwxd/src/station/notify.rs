use super::layout::{
    RESPONSE_FAILED, mcc_update, missed_beacons, nvm_info, rx_mpdu, scan_complete, scd_queue,
};
use crate::pcie::Error;
use ieee80211::header::{FLAG_PROTECTED, Header};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    NvmInfo(usize),
    Mcc(usize),
    Response(usize),
}

impl From<Malformed> for Error {
    fn from(malformed: Malformed) -> Self {
        match malformed {
            Malformed::NvmInfo(bytes) | Malformed::Mcc(bytes) | Malformed::Response(bytes) => {
                Self::Shape(bytes)
            }
        }
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn half(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

pub fn status(payload: &[u8]) -> Result<u32, Malformed> {
    if payload.len() < 4 {
        return Err(Malformed::Response(payload.len()));
    }
    Ok(word(payload, 0))
}

pub const fn failed(group_byte: u8) -> bool {
    group_byte & RESPONSE_FAILED != 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmInfo {
    pub tx_chains: u32,
    pub rx_chains: u32,
    pub location_aware: bool,
    pub band_24g: bool,
    pub band_5g: bool,
}

pub fn nvm_info(payload: &[u8]) -> Result<NvmInfo, Malformed> {
    if payload.len() != nvm_info::BYTES {
        return Err(Malformed::NvmInfo(payload.len()));
    }
    let sku = word(payload, nvm_info::MAC_SKU_FLAGS);
    Ok(NvmInfo {
        tx_chains: word(payload, nvm_info::TX_CHAINS),
        rx_chains: word(payload, nvm_info::RX_CHAINS),
        location_aware: word(payload, nvm_info::LAR_ENABLED) != 0,
        band_24g: sku & nvm_info::SKU_BAND_24G != 0,
        band_5g: sku & nvm_info::SKU_BAND_5G != 0,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regulatory {
    pub status: u32,
    pub country: [u8; 2],
    pub channels: u32,
}

pub fn mcc_response(payload: &[u8]) -> Result<Regulatory, Malformed> {
    if payload.len() < mcc_update::RESPONSE_HEAD_BYTES {
        return Err(Malformed::Mcc(payload.len()));
    }
    let channels = word(payload, mcc_update::RESPONSE_CHANNELS);
    let expected = mcc_update::RESPONSE_HEAD_BYTES as u64 + u64::from(channels) * 4;
    if payload.len() as u64 != expected {
        return Err(Malformed::Mcc(payload.len()));
    }
    Ok(Regulatory {
        status: word(payload, mcc_update::RESPONSE_STATUS),
        country: half(payload, mcc_update::RESPONSE_COUNTRY).to_be_bytes(),
        channels,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueGrant {
    pub queue: u16,
    pub write_pointer: u16,
}

pub fn queue_grant(payload: &[u8]) -> Result<QueueGrant, Malformed> {
    if payload.len() != scd_queue::RESPONSE_BYTES {
        return Err(Malformed::Response(payload.len()));
    }
    Ok(QueueGrant {
        queue: half(payload, scd_queue::RESPONSE_QUEUE),
        write_pointer: half(payload, scd_queue::RESPONSE_WRITE_POINTER),
    })
}

pub fn scan_succeeded(payload: &[u8]) -> Result<bool, Malformed> {
    if payload.len() < scan_complete::BYTES {
        return Err(Malformed::Response(payload.len()));
    }
    Ok(payload[scan_complete::STATUS] == scan_complete::STATUS_SUCCESS)
}

pub fn consecutive_missed_beacons(payload: &[u8]) -> Result<u32, Malformed> {
    if payload.len() < missed_beacons::BYTES {
        return Err(Malformed::Response(payload.len()));
    }
    Ok(word(payload, missed_beacons::CONSECUTIVE))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mpdu {
    pub start: usize,
    pub end: usize,
    pub channel: u8,
    pub rssi: i8,
    pub decrypted: bool,
}

fn rssi(energy_a: u8, energy_b: u8) -> i8 {
    let level = |energy: u8| {
        if energy == 0 {
            i16::MIN
        } else {
            -i16::from(energy)
        }
    };
    let best = level(energy_a).max(level(energy_b));
    if best == i16::MIN {
        i8::MIN
    } else {
        best as i8
    }
}

pub fn rx_mpdu(packet: &mut [u8]) -> Option<Mpdu> {
    if packet.len() < rx_mpdu::DESCRIPTOR_BYTES {
        return None;
    }
    let status = word(packet, rx_mpdu::STATUS);
    if status & (rx_mpdu::STATUS_CRC_OK | rx_mpdu::STATUS_OVERRUN_OK)
        != (rx_mpdu::STATUS_CRC_OK | rx_mpdu::STATUS_OVERRUN_OK)
    {
        return None;
    }
    let length = usize::from(half(packet, rx_mpdu::LENGTH));
    let mut start = rx_mpdu::DESCRIPTOR_BYTES;
    let mut end = start.checked_add(length)?;
    if end > packet.len() {
        return None;
    }
    let ccmp = status & rx_mpdu::STATUS_ENCRYPTION_MASK == rx_mpdu::STATUS_ENCRYPTION_CCMP;
    let (header, body) = Header::parse(&packet[start..end]).ok()?;
    let header_bytes = end - start - body.len();
    if packet[rx_mpdu::FLAGS2] & rx_mpdu::FLAGS2_PAD != 0 {
        let moved = header_bytes + if ccmp { rx_mpdu::CCMP_HEADER_BYTES } else { 0 };
        if start + 2 + moved > end {
            return None;
        }
        packet.copy_within(start..start + moved, start + 2);
        start += 2;
    }
    let decrypted = ccmp
        && header.flags & FLAG_PROTECTED != 0
        && status & (rx_mpdu::STATUS_DECRYPTED | rx_mpdu::STATUS_MIC_OK)
            == (rx_mpdu::STATUS_DECRYPTED | rx_mpdu::STATUS_MIC_OK);
    if ccmp && header.flags & FLAG_PROTECTED != 0 && !decrypted {
        return None;
    }
    if decrypted {
        let mic = if rx_mpdu::FIRMWARE_STRIPS_MIC {
            0
        } else {
            rx_mpdu::CCMP_MIC_BYTES
        };
        let overhead = rx_mpdu::CCMP_HEADER_BYTES + mic;
        if end - start < header_bytes + overhead {
            return None;
        }
        packet.copy_within(
            start + header_bytes + rx_mpdu::CCMP_HEADER_BYTES..end - mic,
            start + header_bytes,
        );
        end -= overhead;
        packet[start + 1] &= !FLAG_PROTECTED;
    }
    Some(Mpdu {
        start,
        end,
        channel: packet[rx_mpdu::CHANNEL],
        rssi: rssi(packet[rx_mpdu::ENERGY_A], packet[rx_mpdu::ENERGY_B]),
        decrypted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{GOOD, data_frame, nvm_response, packet};

    #[test]
    fn short_firmware_status_response_is_refused_as_malformed() {
        assert_eq!(status(&[1, 0]), Err(Malformed::Response(2)));
    }

    #[test]
    fn short_nvm_response_is_refused_with_its_length() {
        assert_eq!(
            nvm_info(&nvm_response()[..400]),
            Err(Malformed::NvmInfo(400))
        );
    }

    #[test]
    fn short_regulatory_response_is_refused_with_its_length() {
        assert_eq!(mcc_response(&[0u8; 24]), Err(Malformed::Mcc(24)));
    }

    #[test]
    fn received_frame_reports_its_channel_and_the_stronger_chain_as_signal() {
        let frame = data_frame(false, b"payload");
        let mut bytes = packet(GOOD, 0, &frame);
        let mpdu = rx_mpdu(&mut bytes).unwrap();
        assert_eq!(&bytes[mpdu.start..mpdu.end], frame.as_slice());
        assert_eq!((mpdu.channel, mpdu.rssi, mpdu.decrypted), (6, -44, false));
    }

    #[test]
    fn frame_with_bad_crc_or_short_packet_is_dropped() {
        let frame = data_frame(false, b"payload");
        assert!(rx_mpdu(&mut packet(rx_mpdu::STATUS_CRC_OK, 0, &frame)).is_none());
        assert!(rx_mpdu(&mut [0u8; 10]).is_none());
        let mut truncated = packet(GOOD, 0, &frame);
        truncated.truncate(truncated.len() - 3);
        assert!(rx_mpdu(&mut truncated).is_none());
    }

    #[test]
    fn header_padding_is_removed_from_a_received_frame() {
        let frame = data_frame(false, b"payload");
        let mut padded = frame[..24].to_vec();
        padded.extend_from_slice(&[0xee, 0xee]);
        padded.extend_from_slice(&frame[24..]);
        let mut bytes = packet(GOOD, rx_mpdu::FLAGS2_PAD, &padded);
        let mpdu = rx_mpdu(&mut bytes).unwrap();
        assert_eq!(&bytes[mpdu.start..mpdu.end], frame.as_slice());
    }

    #[test]
    fn ccmp_frame_decrypted_by_firmware_loses_its_header_mic_and_protected_bit() {
        let mut body = vec![1, 0, 0, 0x20, 0, 0, 0, 0];
        body.extend_from_slice(b"payload");
        body.extend_from_slice(&[0xaa; 8]);
        let sealed = data_frame(true, &body);
        let status = GOOD
            | rx_mpdu::STATUS_ENCRYPTION_CCMP
            | rx_mpdu::STATUS_DECRYPTED
            | rx_mpdu::STATUS_MIC_OK;
        let mut bytes = packet(status, 0, &sealed);
        let mpdu = rx_mpdu(&mut bytes).unwrap();
        assert!(mpdu.decrypted);
        assert_eq!(
            &bytes[mpdu.start..mpdu.end],
            data_frame(false, b"payload").as_slice()
        );
    }

    #[test]
    fn protected_frame_without_a_good_mic_is_dropped() {
        let sealed = data_frame(true, &[0u8; 24]);
        let status = GOOD | rx_mpdu::STATUS_ENCRYPTION_CCMP | rx_mpdu::STATUS_DECRYPTED;
        assert!(rx_mpdu(&mut packet(status, 0, &sealed)).is_none());
    }
}
