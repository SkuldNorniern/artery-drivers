use super::fake::{CONFIGURATION, Chip};
use crate::endpoints::{self, Error};

#[test]
fn the_bulk_in_and_every_bulk_out_endpoint_are_found_and_the_interrupt_one_is_skipped() {
    let found = endpoints::parse(&CONFIGURATION).unwrap();
    assert_eq!(found.receive.address, 0x81);
    assert_eq!(found.receive.max_packet, 512);
    assert_eq!(found.transmit_count, 3);
    assert_eq!(
        [
            found.transmit[0].address,
            found.transmit[1].address,
            found.transmit[2].address
        ],
        [0x02, 0x03, 0x04]
    );
}

#[test]
fn management_frames_use_the_first_out_endpoint_and_data_the_second_when_there_is_one() {
    let three = endpoints::parse(&CONFIGURATION).unwrap();
    assert_eq!(three.management().address, 0x02);
    assert_eq!(three.data().address, 0x03);
    let mut single = CONFIGURATION[..39].to_vec();
    single[2] = 39;
    let one = endpoints::parse(&single).unwrap();
    assert_eq!(one.transmit_count, 1);
    assert_eq!(one.data().address, 0x02);
}

#[test]
fn a_configuration_without_a_bulk_in_or_without_a_bulk_out_is_refused() {
    let mut no_in = CONFIGURATION.to_vec();
    no_in[20] = 0x01;
    assert_eq!(endpoints::parse(&no_in), Err(Error::NoReceive));
    let mut no_out = CONFIGURATION[..32].to_vec();
    no_out[2] = 32;
    assert_eq!(endpoints::parse(&no_out), Err(Error::NoTransmit));
}

#[test]
fn a_descriptor_that_runs_past_the_end_or_has_zero_length_is_malformed() {
    assert_eq!(
        endpoints::parse(&CONFIGURATION[..50]),
        Err(Error::Malformed)
    );
    let mut zero = CONFIGURATION.to_vec();
    zero[9] = 0;
    assert_eq!(endpoints::parse(&zero), Err(Error::Malformed));
}

#[test]
fn endpoints_of_a_second_alternate_setting_are_not_counted() {
    let mut configuration = CONFIGURATION[..39].to_vec();
    configuration.extend([9, 4, 0, 1, 1, 0xFF, 0xFF, 0xFF, 0, 7, 5, 0x05, 2, 0, 2, 0]);
    configuration[2] = configuration.len() as u8;
    assert_eq!(endpoints::parse(&configuration).unwrap().transmit_count, 1);
}

#[test]
fn reading_over_the_bus_asks_for_the_header_and_then_the_whole_descriptor() {
    let mut chip = Chip::new();
    let found = endpoints::read(&mut chip).unwrap();
    assert_eq!(found.transmit_count, 3);
}
