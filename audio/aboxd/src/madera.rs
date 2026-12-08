/// Madera SPI framing: the 32-bit register address with the read flag in its top bit, two pad
/// bytes, then the 16-bit value clocked back during the frame.
pub const READ_FLAG: u8 = 0x80;
pub const FRAME_BYTES: usize = 8;
/// Register 0 reads the silicon id, which the chip reports while its rails are up.
pub const SILICON_ID: u32 = 0x0000_0000;

pub fn read_frame(register: u32) -> [u8; FRAME_BYTES] {
    let [top, second, third, low] = register.to_be_bytes();
    [top | READ_FLAG, second, third, low, 0, 0, 0, 0]
}

pub fn value(frame: &[u8; FRAME_BYTES]) -> u16 {
    u16::from_be_bytes([frame[6], frame[7]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_frame_sets_the_read_flag_on_the_address_msb() {
        assert_eq!(read_frame(SILICON_ID)[0], READ_FLAG);
        assert_eq!(read_frame(0x0102_0304)[..4], [0x81, 0x02, 0x03, 0x04]);
    }

    #[test]
    fn value_is_the_two_bytes_after_the_pad() {
        let frame = [0x80, 0, 0, 0, 0, 0, 0x63, 0x71];
        assert_eq!(value(&frame), 0x6371);
    }
}
