//! Read and write request and response words of the ACPM PMIC protocol. The function code is the
//! low bit of the second request word: 0 reads, 1 writes the value carried in bits 8..16.

/// Shift of the sequence number in the first word, set by the channel on send.
pub const SEQ_SHIFT: u32 = 16;
pub const SEQ_MASK: u32 = 0x3F;

const FUNC_READ: u32 = 0;
const FUNC_WRITE: u32 = 1;
const TYPE_SHIFT: u32 = 8;
const TYPE_MASK: u32 = 0xF;

/// Words of a read of `register` on the PMIC of `pmic_type`. The response carries the value in
/// bits 8..16 of its second word and a status byte in bits 24..32.
pub fn read_words(pmic_type: u8, register: u8) -> [u32; 2] {
    let first = ((u32::from(pmic_type) & TYPE_MASK) << TYPE_SHIFT) | u32::from(register);
    [first, FUNC_READ]
}

/// Words of a write of `value` to `register` on the PMIC of `pmic_type`.
pub fn write_words(pmic_type: u8, register: u8, value: u8) -> [u32; 2] {
    let first = ((u32::from(pmic_type) & TYPE_MASK) << TYPE_SHIFT) | u32::from(register);
    [first, (u32::from(value) << 8) | FUNC_WRITE]
}

pub fn response_value(word: u32) -> u8 {
    (word >> 8) as u8
}

pub fn response_status(word: u32) -> u8 {
    (word >> 24) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    // A read names the PMIC type in bits 8..12 and the register in bits 0..8, and its function
    // code is the read code, so no request this crate builds is a write.
    #[test]
    fn a_read_request_names_the_type_and_register_with_the_read_function() {
        assert_eq!(read_words(0, 0x6C), [0x006C, 0]);
        assert_eq!(read_words(0x12, 0x74), [0x0274, 0]);
    }

    // The value is bits 8..16 of the second word and the status is the top byte, so a refused
    // read is never taken for a register value.
    // A write carries its value where the response carries a read value, with the write function
    // code, so a write is never encoded as a read of the value.
    #[test]
    fn a_write_request_carries_the_value_with_the_write_function() {
        assert_eq!(write_words(0, 0x6C, 0xEC), [0x006C, 0xEC01]);
    }

    #[test]
    fn a_response_value_is_bits_eight_to_fifteen_and_status_is_the_top_byte() {
        assert_eq!(response_value(0x0000_2C00), 0x2C);
        assert_eq!(response_status(0x0100_2C00), 1);
    }
}
