use super::fake::{Event, Scripted};
use crate::vendor::{Error, Vendor};

#[test]
fn a_register_read_is_vendor_request_seven_with_the_address_in_the_index_field() {
    let mut usb = Scripted::default();
    usb.registers.insert(0x1004, 0x7601_0500);
    assert_eq!(usb.read(0x1004), Ok(0x7601_0500));
    assert_eq!(usb.controls(), [[0xC0, 7, 0, 0, 0x04, 0x10, 4, 0]]);
}

#[test]
fn a_register_write_goes_out_as_two_sixteen_bit_halves_two_bytes_apart() {
    let mut usb = Scripted::default();
    usb.write(0x0404, 0xAABB_CCDD).unwrap();
    assert_eq!(
        usb.controls(),
        [
            [0x40, 2, 0xDD, 0xCC, 0x04, 0x04, 0, 0],
            [0x40, 2, 0xBB, 0xAA, 0x06, 0x04, 0, 0]
        ]
    );
}

#[test]
fn a_command_engine_write_uses_its_own_request_number() {
    let mut usb = Scripted::default();
    usb.write_fce(0x0230, 1).unwrap();
    assert!(usb.controls().iter().all(|setup| setup[1] == 0x42));
}

#[test]
fn a_request_that_fails_is_retried_a_bounded_number_of_times_with_a_pause_each() {
    let mut usb = Scripted {
        failing_controls: 3,
        ..Scripted::default()
    };
    assert_eq!(usb.read(0), Ok(0));
    assert_eq!(usb.slept_us, 3 * 5_000);
    usb.failing_controls = 100;
    assert_eq!(usb.read(0), Err(Error::Usb));
    assert_eq!(
        usb.events
            .iter()
            .filter(|event| matches!(event, Event::Control(_)))
            .count(),
        4 + 10
    );
}

#[test]
fn modify_keeps_the_bits_outside_the_mask() {
    let mut usb = Scripted::default();
    usb.registers.insert(0x0100, 0b1010_1010);
    assert_eq!(
        usb.modify(0x0100, 0b0000_1111, 0b0101_0000),
        Ok(0b1111_0000)
    );
}

#[test]
fn a_poll_that_never_settles_reports_a_timeout_after_the_attempts_it_was_given() {
    let mut usb = Scripted::default();
    assert_eq!(
        usb.poll(0x0100, 1, 1, 4),
        Err(Error::Timeout("register did not settle"))
    );
    assert_eq!(usb.controls().len(), 4);
}
