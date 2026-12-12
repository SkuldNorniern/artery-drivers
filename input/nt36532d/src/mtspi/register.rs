//! Register offsets of the MediaTek SPI host (IPM layout, `mediatek,mt6985-spi` data).
//! Offsets and bit positions are facts from the OEM module and the mainline register table; the
//! OEM module wins where they differ (see the private facts note).

pub const CFG1: u32 = 0x04;
pub const TX_DATA: u32 = 0x10;
pub const RX_DATA: u32 = 0x14;
pub const CMD: u32 = 0x18;
pub const STATUS0: u32 = 0x1c;
pub const STATUS1: u32 = 0x20;

pub const STATUS0_PAUSED: u32 = 1 << 1;

pub const CMD_ACT: u32 = 1 << 0;
pub const CMD_RESUME: u32 = 1 << 1;
pub const CMD_RST: u32 = 1 << 2;

/// The IPM packet length field of CFG1: bits 31..16, holding the packet length minus one.
pub const CFG1_PACKET_LENGTH_SHIFT: u32 = 16;
pub const CFG1_PACKET_LENGTH_MASK: u32 = 0xffff << CFG1_PACKET_LENGTH_SHIFT;

/// CFG1 with its packet length field set for a packet of `bytes` bytes, the other bits kept.
/// Returns `None` when `bytes` is zero or does not fit the field.
pub const fn with_packet_length(cfg1: u32, bytes: u32) -> Option<u32> {
    if bytes == 0 || bytes > 0x1_0000 {
        return None;
    }
    let field = (bytes - 1) << CFG1_PACKET_LENGTH_SHIFT;
    Some((cfg1 & !CFG1_PACKET_LENGTH_MASK) | field)
}
