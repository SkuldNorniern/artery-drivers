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
