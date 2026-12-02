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
