pub const CCK_1: u8 = 0x00;
pub const CCK_11: u8 = 0x03;
pub const OFDM_6: u8 = 0x04;
pub const OFDM_24: u8 = 0x08;

pub const fn is_cck(rate: u8) -> bool {
    rate <= CCK_11
}
