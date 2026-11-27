use crate::bus::{Control, setup};

pub const CONFIGURATION_BYTES_MAX: usize = 512;
pub const TYPE_INTERFACE: u8 = 4;
pub const TYPE_ENDPOINT: u8 = 5;
pub const TRANSFER_MASK: u8 = 0x03;
pub const ENDPOINT_BULK: u8 = 2;
pub const ENDPOINT_INTERRUPT: u8 = 3;
pub const ENDPOINT_IN: u8 = 0x80;
pub const BULK_MAX: usize = 8;

const DEVICE_TO_HOST: u8 = 0x80;
const GET_DESCRIPTOR: u8 = 0x06;
const GET_CONFIGURATION: u8 = 0x08;
const DESCRIPTOR_DEVICE: u16 = 0x0100;
const DESCRIPTOR_CONFIGURATION: u16 = 0x0200;
const DEVICE_BYTES: usize = 18;
const CONFIGURATION_HEAD: usize = 9;
const MAX_PACKET_MASK: u16 = 0x7FF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Transfer,
    NoConfiguration,
    NoBulk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub address: u8,
    pub max_packet: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor<'a> {
    pub kind: u8,
    pub bytes: &'a [u8],
}

impl Descriptor<'_> {
    pub fn interface(&self) -> Option<Interface> {
        match *self.bytes {
            [
                _,
                TYPE_INTERFACE,
                number,
                alternate,
                _,
                class,
                subclass,
                protocol,
                ..,
            ] => Some(Interface {
                number,
                alternate,
                class,
                subclass,
                protocol,
            }),
            _ => None,
        }
    }

    pub fn endpoint(&self) -> Option<Endpoint> {
        match *self.bytes {
            [_, TYPE_ENDPOINT, address, _, low, high, ..] => Some(Endpoint {
                address,
                max_packet: u16::from_le_bytes([low, high]) & MAX_PACKET_MASK,
            }),
            _ => None,
        }
    }

    pub fn transfer(&self) -> Option<u8> {
        match *self.bytes {
            [_, TYPE_ENDPOINT, _, attributes, ..] => Some(attributes & TRANSFER_MASK),
            _ => None,
        }
    }
}

pub struct Descriptors<'a> {
    rest: &'a [u8],
}

pub const fn walk(configuration: &[u8]) -> Descriptors<'_> {
    Descriptors {
        rest: configuration,
    }
}

impl<'a> Iterator for Descriptors<'a> {
    type Item = Result<Descriptor<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let &length = self.rest.first()?;
        let length = usize::from(length);
        if length < 2 || length > self.rest.len() {
            self.rest = &[];
            return Some(Err(Error::Malformed));
        }
        let (bytes, rest) = self.rest.split_at(length);
        self.rest = rest;
        Some(Ok(Descriptor {
            kind: bytes[1],
            bytes,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkPipes {
    inbound: [Endpoint; BULK_MAX],
    inbound_count: usize,
    outbound: [Endpoint; BULK_MAX],
    outbound_count: usize,
}

impl BulkPipes {
    pub fn inbound(&self, index: usize) -> Option<Endpoint> {
        self.inbound[..self.inbound_count].get(index).copied()
    }

    pub fn outbound(&self, index: usize) -> Option<Endpoint> {
        self.outbound[..self.outbound_count].get(index).copied()
    }

    pub const fn inbound_count(&self) -> usize {
        self.inbound_count
    }

    pub const fn outbound_count(&self) -> usize {
        self.outbound_count
    }
}

pub fn bulk_pipes(configuration: &[u8], class: Option<u8>) -> Result<BulkPipes, Error> {
    let empty = Endpoint {
        address: 0,
        max_packet: 0,
    };
    let mut found = BulkPipes {
        inbound: [empty; BULK_MAX],
        inbound_count: 0,
        outbound: [empty; BULK_MAX],
        outbound_count: 0,
    };
    let mut default_alternate = false;
    for item in walk(configuration) {
        let item = item?;
        if let Some(interface) = item.interface() {
            if found.inbound_count + found.outbound_count > 0 {
                break;
            }
            default_alternate =
                interface.alternate == 0 && class.is_none_or(|wanted| wanted == interface.class);
            continue;
        }
        let (true, Some(endpoint), Some(ENDPOINT_BULK)) =
            (default_alternate, item.endpoint(), item.transfer())
        else {
            continue;
        };
        let (list, count) = if endpoint.address & ENDPOINT_IN != 0 {
            (&mut found.inbound, &mut found.inbound_count)
        } else {
            (&mut found.outbound, &mut found.outbound_count)
        };
        if let Some(slot) = list.get_mut(*count) {
            *slot = endpoint;
            *count += 1;
        }
    }
    if found.inbound_count + found.outbound_count == 0 {
        return Err(Error::NoBulk);
    }
    Ok(found)
}

fn read<C: Control>(
    control: &mut C,
    value: u16,
    index: u16,
    out: &mut [u8],
) -> Result<usize, Error> {
    let request = setup(
        DEVICE_TO_HOST,
        GET_DESCRIPTOR,
        value,
        index,
        out.len() as u16,
    );
    control.control(request, out).map_err(|_| Error::Transfer)
}

pub fn read_configuration<C: Control>(
    control: &mut C,
    buffer: &mut [u8; CONFIGURATION_BYTES_MAX],
) -> Result<usize, Error> {
    let mut active = [0u8; 1];
    let request = setup(DEVICE_TO_HOST, GET_CONFIGURATION, 0, 0, 1);
    match control.control(request, &mut active) {
        Ok(1) => {}
        _ => return Err(Error::Transfer),
    }
    let mut device = [0u8; DEVICE_BYTES];
    read(control, DESCRIPTOR_DEVICE, 0, &mut device)?;
    for index in 0..u16::from(device[17]) {
        let mut head = [0u8; CONFIGURATION_HEAD];
        read(control, DESCRIPTOR_CONFIGURATION | index, 0, &mut head)?;
        if head[5] != active[0] {
            continue;
        }
        let total = usize::from(u16::from_le_bytes([head[2], head[3]]))
            .clamp(head.len(), CONFIGURATION_BYTES_MAX);
        let length = read(
            control,
            DESCRIPTOR_CONFIGURATION | index,
            0,
            &mut buffer[..total],
        )?;
        return Ok(length.min(total));
    }
    Err(Error::NoConfiguration)
}
