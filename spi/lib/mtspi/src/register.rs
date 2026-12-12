//! Register offsets of the MediaTek SPI host (IPM layout, `mediatek,mt6985-spi` data).
//! Offsets and bit positions are facts from the mainline register table and the OEM module.

pub const CFG0: u32 = 0x00;
pub const CFG1: u32 = 0x04;
pub const TX_DATA: u32 = 0x10;
pub const RX_DATA: u32 = 0x14;
pub const CMD: u32 = 0x18;
pub const STATUS0: u32 = 0x1c;
pub const PAD_SEL: u32 = 0x24;
pub const CFG3_IPM: u32 = 0x40;

pub const CMD_ACT: u32 = 1 << 0;
pub const CMD_RST: u32 = 1 << 2;

/// The IPM packet length field of CFG1: bits 31..16.
pub const CFG1_PACKET_LENGTH_SHIFT: u32 = 16;
pub const CFG1_PACKET_LENGTH_MASK: u32 = 0xffff << CFG1_PACKET_LENGTH_SHIFT;

/// CFG1 with its packet length field set to `length` bytes, the other bits kept. Returns `None`
/// when `length` does not fit the field.
pub const fn with_packet_length(cfg1: u32, length: u32) -> Option<u32> {
    if length > 0xffff {
        return None;
    }
    Some((cfg1 & !CFG1_PACKET_LENGTH_MASK) | (length << CFG1_PACKET_LENGTH_SHIFT))
}
