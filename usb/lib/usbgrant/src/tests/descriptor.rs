use crate::bus::{Control, Fault, setup};
use crate::descriptor::{
    CONFIGURATION_BYTES_MAX, Endpoint, Error, bulk_pipes, read_configuration, walk,
};

const CONFIGURATION: [u8; 39] = [
    9, 2, 39, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 3, 0xff, 0xff, 0xff, 0, 7, 5, 0x81, 2, 0x00, 0x02,
    0, 7, 5, 0x02, 2, 0x00, 0x02, 0, 7, 5, 0x03, 2, 0x40, 0x00, 0,
];

#[test]
fn bulk_pipes_list_endpoints_by_direction_in_descriptor_order() {
    let pipes = bulk_pipes(&CONFIGURATION, None).unwrap();
    assert_eq!(pipes.inbound_count(), 1);
    assert_eq!(pipes.outbound_count(), 2);
    assert_eq!(
        pipes.inbound(0),
        Some(Endpoint {
            address: 0x81,
            max_packet: 512
        })
    );
    assert_eq!(pipes.outbound(0).map(|endpoint| endpoint.address), Some(2));
    assert_eq!(pipes.outbound(1).map(|endpoint| endpoint.address), Some(3));
    assert_eq!(pipes.outbound(2), None);
}

#[test]
fn bulk_pipes_ignore_endpoints_of_a_non_default_alternate_setting() {
    let mut configuration = CONFIGURATION;
    configuration[12] = 1;
    assert_eq!(bulk_pipes(&configuration, None), Err(Error::NoBulk));
}

#[test]
fn bulk_pipes_stop_at_the_second_interface_that_follows_endpoints() {
    let mut configuration = [0u8; 48];
    configuration[..39].copy_from_slice(&CONFIGURATION);
    configuration[39..48].copy_from_slice(&[9, 4, 1, 0, 1, 8, 6, 80, 0]);
    let pipes = bulk_pipes(&configuration, None).unwrap();
    assert_eq!(pipes.inbound_count() + pipes.outbound_count(), 3);
}

#[test]
fn a_descriptor_longer_than_the_data_is_reported_once_and_ends_the_walk() {
    let mut walked = walk(&[9, 4, 0, 0, 0, 0, 0, 0, 0, 7, 5, 1]);
    assert!(walked.next().is_some_and(|item| item.is_ok()));
    assert_eq!(walked.next(), Some(Err(Error::Malformed)));
    assert_eq!(walked.next(), None);
}

struct Device {
    configurations: [&'static [u8]; 2],
    active: u8,
}

impl Control for Device {
    fn control(&mut self, request: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let [_, kind, low, high, ..] = request;
        let source: &[u8] = match (kind, high) {
            (8, _) => &[self.active],
            (6, 1) => &[18, 1, 0, 2, 0, 0, 0, 64, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2],
            (6, 2) => self.configurations[usize::from(low)],
            _ => return Err(Fault::Stalled),
        };
        let count = source.len().min(data.len());
        data[..count].copy_from_slice(&source[..count]);
        Ok(count)
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, _: u32) {}
}

#[test]
fn the_active_configuration_is_the_one_read() {
    let first: &[u8] = &[9, 2, 9, 0, 1, 1, 0, 0x80, 250];
    let second: &[u8] = &[9, 2, 9, 0, 1, 2, 0, 0x80, 250];
    let mut device = Device {
        configurations: [first, second],
        active: 2,
    };
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(&mut device, &mut buffer).unwrap();
    assert_eq!(&buffer[..length], second);
    device.active = 3;
    assert_eq!(
        read_configuration(&mut device, &mut buffer),
        Err(Error::NoConfiguration)
    );
}

#[test]
fn a_setup_packet_is_little_endian() {
    assert_eq!(
        setup(0xC0, 5, 0x1234, 0x0056, 0x0007),
        [0xC0, 5, 0x34, 0x12, 0x56, 0, 7, 0]
    );
}

#[test]
fn bulk_pipes_skip_an_interface_of_another_class_when_one_is_asked_for() {
    let mut configuration = [0u8; 48];
    configuration[..9].copy_from_slice(&[9, 2, 48, 0, 2, 1, 0, 0x80, 250]);
    configuration[9..18].copy_from_slice(&[9, 4, 0, 0, 1, 8, 6, 80, 0]);
    configuration[18..25].copy_from_slice(&[7, 5, 0x81, 2, 0, 2, 0]);
    configuration[25..34].copy_from_slice(&[9, 4, 1, 0, 1, 0xff, 0xff, 0xff, 0]);
    configuration[34..41].copy_from_slice(&[7, 5, 0x83, 2, 0, 2, 0]);
    configuration[41..48].copy_from_slice(&[7, 5, 0x04, 2, 0, 2, 0]);
    let any = bulk_pipes(&configuration, None).unwrap();
    assert_eq!(any.inbound(0).map(|endpoint| endpoint.address), Some(0x81));
    let vendor = bulk_pipes(&configuration, Some(0xff)).unwrap();
    assert_eq!(
        vendor.inbound(0).map(|endpoint| endpoint.address),
        Some(0x83)
    );
    assert_eq!(
        vendor.outbound(0).map(|endpoint| endpoint.address),
        Some(0x04)
    );
    assert_eq!(bulk_pipes(&configuration, Some(0x09)), Err(Error::NoBulk));
}
