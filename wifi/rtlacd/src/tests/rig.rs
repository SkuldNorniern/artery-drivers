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

pub fn tables(five_ghz: bool) -> Vec<u8> {
    let mut sections = vec![
        (Kind::Enable, vec![write(0x0005, 1, 0x01)]),
        (Kind::FirmwarePrepare, vec![write(0x0080, 4, 0x0000_0001)]),
        (Kind::FirmwareChunk, vec![write(0x020A, 1, 0x01)]),
        (Kind::FirmwareStart, vec![write(0x0081, 1, 0x40)]),
        (Kind::Mac, vec![write(0x0420, 1, 0x40)]),
        (Kind::Baseband, vec![write(0x0800, 4, 0x8000_0001)]),
        (Kind::Agc, vec![write(0x0C00, 4, 0x7B00_0001)]),
        (Kind::Radio, vec![radio(0x18, 0x0C01), radio(0x00, 0x30000)]),
        (Kind::Band2g, vec![write(0x0808, 4, 0x0000_0002)]),
        (Kind::Disable, vec![write(0x0005, 1, 0x00)]),
    ];
    if five_ghz {
        sections.push((Kind::Band5g, vec![write(0x0808, 4, 0x0000_0005)]));
    }
    container(&sections)
}

pub fn image(sections: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = b"RTLF".to_vec();
    bytes.extend([1, sections.len() as u8]);
    bytes.extend(0x0123u16.to_le_bytes());
    for (address, data) in sections {
        bytes.extend([1, 0, 0, 0]);
        bytes.extend(address.to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
    }
    bytes
}

pub fn payload(length: usize, seed: u8) -> Vec<u8> {
    (0..length)
        .map(|index| (index as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

pub fn standard_image() -> Vec<u8> {
    image(&[
        (0x0020_0000, payload(5000, 1)),
        (0x0030_0000, payload(100, 9)),
    ])
}

pub fn rx_packet(payload: &[u8], info: &[u8], rate: u32, flags: u32) -> Vec<u8> {
    let first = payload.len() as u32 | flags | (info.len() as u32 / 8) << 16 | 1 << 28 | 1 << 29;
    let mut bytes = Vec::new();
    bytes.extend(first.to_le_bytes());
    bytes.extend([0u8; 8]);
    bytes.extend(rate.to_le_bytes());
    bytes.extend([0u8; 8]);
    bytes.extend(info);
    bytes.extend(payload);
    bytes.resize(bytes.len().next_multiple_of(128), 0);
    bytes
}
