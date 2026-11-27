use crate::firmware::HEADER_BYTES;
use rtlusb::tables::Kind;

pub fn entry(op: u8, width: u8, address: u16, first: u32, second: u32) -> [u8; 12] {
    let mut bytes = [0u8; 12];
    bytes[0] = op;
    bytes[1] = width;
    bytes[2..4].copy_from_slice(&address.to_le_bytes());
    bytes[4..8].copy_from_slice(&first.to_le_bytes());
    bytes[8..12].copy_from_slice(&second.to_le_bytes());
    bytes
}

pub fn write(address: u16, width: u8, value: u32) -> [u8; 12] {
    entry(1, width, address, value, 0)
}

pub fn poll(address: u16, width: u8, mask: u32, expected: u32) -> [u8; 12] {
    entry(3, width, address, mask, expected)
}

pub fn delay(microseconds: u32) -> [u8; 12] {
    entry(4, 0, 0, microseconds, 0)
}

pub fn radio(register: u8, value: u32) -> [u8; 12] {
    entry(5, 0, u16::from(register), value, 0)
}

pub fn container(sections: &[(Kind, Vec<[u8; 12]>)]) -> Vec<u8> {
    let mut bytes = b"RTLT".to_vec();
    bytes.extend([1, sections.len() as u8, 0, 0]);
    for (kind, entries) in sections {
        bytes.extend([kind.tag(), 0]);
        bytes.extend((entries.len() as u16).to_le_bytes());
        for entry in entries {
            bytes.extend(entry);
        }
    }
    bytes
}

pub fn full_tables() -> Vec<u8> {
    container(&[
        (
            Kind::Enable,
            vec![write(0x0005, 1, 0x01), poll(0x0005, 1, 0x01, 0x01)],
        ),
        (Kind::Mac, vec![write(0x0420, 1, 0x40), delay(10)]),
        (Kind::Baseband, vec![write(0x0800, 4, 0x8000_0001)]),
        (Kind::Agc, vec![write(0x0C00, 4, 0x7B00_0001)]),
        (Kind::Radio, vec![radio(0x18, 0x0C01), radio(0x00, 0x30000)]),
        (Kind::Disable, vec![write(0x0005, 1, 0x00)]),
    ])
}

pub fn firmware_bytes(payload: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_BYTES];
    bytes[0..2].copy_from_slice(&0x88E1u16.to_le_bytes());
    bytes[4..6].copy_from_slice(&0x0014u16.to_le_bytes());
    bytes[6] = 2;
    bytes.extend((0..payload).map(|index| (index * 7 + 3) as u8));
    bytes
}

pub const RX_CRC_ERROR: u32 = 1 << 14;
pub const RX_PHY_STATUS: u32 = 1 << 26;

pub fn rx_packet(payload: &[u8], info: &[u8], shift: u32, rate: u32, flags: u32) -> Vec<u8> {
    let mut first = payload.len() as u32 | flags | (info.len() as u32 / 8) << 16 | shift << 24;
    first |= 1 << 28 | 1 << 29;
    let mut bytes = Vec::new();
    bytes.extend(first.to_le_bytes());
    bytes.extend([0u8; 8]);
    bytes.extend(rate.to_le_bytes());
    bytes.extend([0u8; 8]);
    bytes.extend(info);
    bytes.resize(bytes.len() + shift as usize, 0);
    bytes.extend(payload);
    bytes.resize(bytes.len().next_multiple_of(128), 0);
    bytes
}
