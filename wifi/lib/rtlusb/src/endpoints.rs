use usbgrant::bus::Control;
use usbgrant::descriptor::{
    self, CONFIGURATION_BYTES_MAX, Endpoint, bulk_pipes, read_configuration,
};

pub const TRANSMIT_MAX: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Bus,
    Malformed,
    NoReceive,
    NoTransmit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub receive: Endpoint,
    pub transmit: [Endpoint; TRANSMIT_MAX],
    pub transmit_count: usize,
}

impl Endpoints {
    pub fn management(&self) -> Endpoint {
        self.transmit[0]
    }

    pub fn data(&self) -> Endpoint {
        self.transmit[usize::from(self.transmit_count > 1)]
    }
}

pub fn parse(configuration: &[u8]) -> Result<Endpoints, Error> {
    let pipes = bulk_pipes(configuration, None).map_err(|error| match error {
        descriptor::Error::NoBulk => Error::NoReceive,
        _ => Error::Malformed,
    })?;
    let receive = pipes.inbound(0).ok_or(Error::NoReceive)?;
    let mut transmit = [receive; TRANSMIT_MAX];
    let transmit_count = pipes.outbound_count().min(TRANSMIT_MAX);
    if transmit_count == 0 {
        return Err(Error::NoTransmit);
    }
    for (index, slot) in transmit[..transmit_count].iter_mut().enumerate() {
        *slot = pipes.outbound(index).ok_or(Error::NoTransmit)?;
    }
    Ok(Endpoints {
        receive,
        transmit,
        transmit_count,
    })
}

pub fn read<C: Control>(control: &mut C) -> Result<Endpoints, Error> {
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(control, &mut buffer).map_err(|error| match error {
        descriptor::Error::Malformed => Error::Malformed,
        _ => Error::Bus,
    })?;
    parse(&buffer[..length])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{CONFIGURATION, Chip};

    #[test]
    fn per_usb_2_0_bulk_in_and_every_bulk_out_endpoint_are_found_and_interrupt_is_skipped() {
        let found = parse(&CONFIGURATION).unwrap();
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
    fn management_frames_use_the_first_bulk_out_endpoint_and_data_the_second() {
        let three = parse(&CONFIGURATION).unwrap();
        assert_eq!(three.management().address, 0x02);
        assert_eq!(three.data().address, 0x03);
        let mut single = CONFIGURATION[..39].to_vec();
        single[2] = 39;
        let one = parse(&single).unwrap();
        assert_eq!(one.transmit_count, 1);
        assert_eq!(one.data().address, 0x02);
    }

    #[test]
    fn per_usb_2_0_configuration_without_a_bulk_in_or_bulk_out_endpoint_is_refused() {
        let mut no_in = CONFIGURATION.to_vec();
        no_in[20] = 0x01;
        assert_eq!(parse(&no_in), Err(Error::NoReceive));
        let mut no_out = CONFIGURATION[..32].to_vec();
        no_out[2] = 32;
        assert_eq!(parse(&no_out), Err(Error::NoTransmit));
    }

    #[test]
    fn per_usb_2_0_descriptor_past_the_end_or_of_zero_length_is_malformed() {
        assert_eq!(parse(&CONFIGURATION[..50]), Err(Error::Malformed));
        let mut zero = CONFIGURATION.to_vec();
        zero[9] = 0;
        assert_eq!(parse(&zero), Err(Error::Malformed));
    }

    #[test]
    fn per_usb_2_0_endpoints_of_an_alternate_setting_are_not_counted() {
        let mut configuration = CONFIGURATION[..39].to_vec();
        configuration.extend([9, 4, 0, 1, 1, 0xFF, 0xFF, 0xFF, 0, 7, 5, 0x05, 2, 0, 2, 0]);
        configuration[2] = configuration.len() as u8;
        assert_eq!(parse(&configuration).unwrap().transmit_count, 1);
    }

    #[test]
    fn bus_read_of_the_configuration_finds_the_endpoints() {
        let mut chip = Chip::new();
        let found = read(&mut chip).unwrap();
        assert_eq!(found.transmit_count, 3);
    }
}
