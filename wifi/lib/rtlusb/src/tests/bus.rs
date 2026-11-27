use super::fake::{Chip, Event};
use crate::bus::{BLOCK_BYTES, Registers};

#[test]
fn a_register_read_is_a_vendor_request_five_with_the_address_in_the_value_field() {
    let mut chip = Chip::new();
    chip.registers[0x0608] = 0x34;
    chip.registers[0x0609] = 0x12;
    let mut registers = Registers::new(chip);
    assert_eq!(registers.get(0x0608, 2), Ok(0x1234));
}

#[test]
fn a_register_write_goes_out_little_endian_at_the_requested_width() {
    let mut registers = Registers::new(Chip::new());
    registers.put(0x0610, 4, 0x0403_0201).unwrap();
    registers.put(0x0620, 1, 0x7F).unwrap();
    assert_eq!(
        registers.bus.writes(),
        [(0x0610, vec![1, 2, 3, 4]), (0x0620, vec![0x7F])]
    );
}

#[test]
fn update_keeps_the_bits_it_was_not_asked_to_touch() {
    let mut chip = Chip::new();
    chip.registers[0x0100] = 0b1010_1010;
    let mut registers = Registers::new(chip);
    registers
        .update(0x0100, 1, 0b0000_1111, 0b0101_0000)
        .unwrap();
    assert_eq!(registers.get(0x0100, 1), Ok(0b1111_0000));
}

#[test]
fn a_width_other_than_one_two_or_four_is_refused_without_a_transfer() {
    let mut registers = Registers::new(Chip::new());
    assert!(registers.get(0x0100, 5).is_err());
    assert!(registers.put(0x0100, 5, 1).is_err());
    assert!(registers.bus.events.is_empty());
}

#[test]
fn a_block_larger_than_the_transfer_limit_is_refused() {
    let mut registers = Registers::new(Chip::new());
    assert!(registers.write(0x1000, &[0; BLOCK_BYTES]).is_ok());
    assert!(registers.write(0x1000, &[0; BLOCK_BYTES + 1]).is_err());
}

#[test]
fn a_poll_that_never_matches_pauses_between_reads_and_reports_a_timeout() {
    let mut registers = Registers::new(Chip::new());
    assert_eq!(registers.poll(0x0005, 1, (1, 1), 3), Ok(false));
    let pauses = registers
        .bus
        .events
        .iter()
        .filter(|event| matches!(event, Event::Pause(_)))
        .count();
    assert_eq!(pauses, 3);
}

#[test]
fn a_failed_read_is_a_fault_and_not_a_zero() {
    let mut chip = Chip::new();
    chip.fail_reads = true;
    let mut registers = Registers::new(chip);
    assert!(registers.get(0x0100, 1).is_err());
}
