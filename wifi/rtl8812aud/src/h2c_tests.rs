use crate::fake::Device;
use crate::h2c::{self, Error, Mailbox};
use rtlusb::bus::Registers;

const STATUS: u16 = 0x01CC;

#[test]
fn a_command_is_written_extension_first_then_its_box() {
    let mut device = Device::default();
    let mut mailbox = Mailbox::default();
    mailbox
        .send(
            &mut Registers::new(&mut device),
            &h2c::media_status(true, 0),
        )
        .expect("send");
    let box_write = device
        .setups
        .iter()
        .position(|setup| setup[2] == 0xD0 && setup[1] == 0x05);
    let extension_write = device
        .setups
        .iter()
        .position(|setup| setup[2] == 0xF0 && setup[1] == 0x05);
    assert!(extension_write < box_write);
    assert_eq!(device.registers.get(&0x01D0).copied(), Some(0x01));
    assert_eq!(device.registers.get(&0x01D1).copied(), Some(0x01));
}

#[test]
fn the_next_command_uses_the_next_box() {
    let mut device = Device::default();
    let mut mailbox = Mailbox::default();
    mailbox
        .send(
            &mut Registers::new(&mut device),
            &h2c::media_status(true, 0),
        )
        .expect("first");
    mailbox
        .send(
            &mut Registers::new(&mut device),
            &h2c::media_status(false, 3),
        )
        .expect("second");
    assert_eq!(device.registers.get(&0x01D4).copied(), Some(0x01));
    assert_eq!(device.registers.get(&0x01D6).copied(), Some(3));
}

#[test]
fn a_box_the_firmware_has_not_freed_refuses_the_command() {
    let mut device = Device::default();
    device.registers.insert(STATUS, 0x01);
    let mut mailbox = Mailbox::default();
    assert_eq!(
        mailbox.send(
            &mut Registers::new(&mut device),
            &h2c::media_status(true, 0)
        ),
        Err(Error::Busy)
    );
    assert!(device.setups.iter().all(|setup| setup[2] != 0xD0));
}

#[test]
fn a_media_status_report_carries_the_connection_and_the_station() {
    assert_eq!(
        h2c::media_status(true, 5),
        [0x01, 0x01, 0x05, 0, 0, 0, 0, 0]
    );
}
