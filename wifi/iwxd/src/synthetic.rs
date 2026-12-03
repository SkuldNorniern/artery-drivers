use crate::firmware::pnvm::Target;
use crate::firmware::ucode::{CPU_SEPARATOR, MAGIC, PAGING_SEPARATOR};
use crate::station::layout::{nvm_info, rx_mpdu};
use std::vec::Vec;

pub const MAC_TYPE: u16 = 0x042;
pub const RF_ID: u16 = 0x10d;
pub const SKU: [u32; 3] = [0x1111_0001, 0x2222_0002, 0x3333_0003];
pub const LOADER: &[u8] = b"synthetic-loader-image";

pub const TARGET: Target = Target {
    mac_type: MAC_TYPE,
    rf_id: RF_ID,
    sku: SKU,
};

pub fn word(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

pub fn tlv(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(word(kind));
    out.extend(word(data.len() as u32));
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

pub fn section(kind: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    let mut body = word(offset).to_vec();
    body.extend(data);
    tlv(kind, &body)
}

pub fn container(tlvs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(word(0));
    out.extend(word(MAGIC));
    let mut human = [0u8; 64];
    human[..13].copy_from_slice(b"77.synthetic.");
    out.extend(human);
    out.extend(word(0x4d00_0000));
    out.extend(word(9001));
    out.extend([0u8; 8]);
    for entry in tlvs {
        out.extend(entry);
    }
    out
}

pub fn runtime_sections() -> Vec<Vec<u8>> {
    vec![
        section(19, 0x0100, &[1u8; 300]),
        section(19, 0x0200, &[2u8; 17]),
        section(19, CPU_SEPARATOR, &[]),
        section(19, 0x8000_0000, &[3u8; 4096]),
        section(19, PAGING_SEPARATOR, &[]),
        section(19, 0xAA00_0000, &[4u8; 64]),
    ]
}

pub fn ucode() -> Vec<u8> {
    ucode_with(true)
}

pub fn ucode_with(fragmented: bool) -> Vec<u8> {
    let capa = if fragmented { 1 } else { 0 };
    let mut tlvs = vec![
        tlv(18, &word(0x0400_0004)),
        tlv(29, &[word(0), word(1 << 20)].concat()),
        tlv(30, &[word(1), word(capa)].concat()),
        tlv(27, &word(2)),
        tlv(36, &[word(77), word(0xdead), word(3)].concat()),
        tlv(23, &word(0x0030)),
        tlv(52, LOADER),
        tlv(48, &[0x4, 0x0, 3, 1, 0xfe, 0xc, 2, 0]),
        tlv(0x100, &word(16)),
        tlv(9999, b"unknown-kind"),
    ];
    tlvs.extend(runtime_sections());
    container(&tlvs)
}

pub fn pnvm_section(version: u32, mac: u16, rf: u16, chunks: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut out = vec![
        tlv(62, &word(version)),
        tlv(58, &[mac.to_le_bytes(), rf.to_le_bytes()].concat()),
    ];
    out.push(section(19, 0xDDDD_EEEE, &[]));
    for chunk in chunks {
        out.push(section(19, 0, chunk));
    }
    out
}

pub fn pnvm_sku(sku: [u32; 3]) -> Vec<u8> {
    tlv(64, &[word(sku[0]), word(sku[1]), word(sku[2])].concat())
}

pub fn pnvm() -> Vec<u8> {
    let mut out = pnvm_sku([9, 9, 9]);
    for entry in pnvm_section(5, MAC_TYPE, RF_ID, &[&[0xee; 8]]) {
        out.extend(entry);
    }
    out.extend(pnvm_sku(SKU));
    for entry in pnvm_section(0x0102_0304, MAC_TYPE, RF_ID, &[&[0xa5; 96], &[0x5a; 40]]) {
        out.extend(entry);
    }
    out
}

pub fn expected_sections() -> Vec<Vec<u8>> {
    vec![
        vec![1u8; 300],
        vec![2u8; 17],
        vec![3u8; 4096],
        vec![4u8; 64],
    ]
}

pub fn pnvm_chunks() -> Vec<Vec<u8>> {
    vec![vec![0xa5; 96], vec![0x5a; 40]]
}

pub const BSSID: [u8; 6] = [2, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
pub const SELF: [u8; 6] = [2, 0x11, 0x22, 0x33, 0x44, 0x55];
pub const GOOD: u32 = rx_mpdu::STATUS_CRC_OK | rx_mpdu::STATUS_OVERRUN_OK;

pub fn nvm_response() -> Vec<u8> {
    let mut response = vec![0u8; nvm_info::BYTES];
    response[nvm_info::MAC_SKU_FLAGS..nvm_info::MAC_SKU_FLAGS + 4]
        .copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::TX_CHAINS..nvm_info::TX_CHAINS + 4].copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::RX_CHAINS..nvm_info::RX_CHAINS + 4].copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::LAR_ENABLED] = 1;
    response
}

pub fn packet(status: u32, flags2: u8, frame: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; rx_mpdu::DESCRIPTOR_BYTES];
    bytes[..2].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    bytes[rx_mpdu::FLAGS2] = flags2;
    bytes[rx_mpdu::STATUS..rx_mpdu::STATUS + 4].copy_from_slice(&status.to_le_bytes());
    bytes[rx_mpdu::ENERGY_A] = 50;
    bytes[rx_mpdu::ENERGY_B] = 44;
    bytes[rx_mpdu::CHANNEL] = 6;
    bytes.extend_from_slice(frame);
    bytes
}

pub fn data_frame(protected: bool, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x08, if protected { 0x42 } else { 0x02 }, 0, 0];
    frame.extend_from_slice(&SELF);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(body);
    frame
}
