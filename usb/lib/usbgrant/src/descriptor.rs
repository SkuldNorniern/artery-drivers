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

#[cfg(test)]
mod tests {
    use super::{CONFIGURATION_BYTES_MAX, Endpoint, Error, bulk_pipes, read_configuration, walk};
    use crate::bus::{Control, Fault};

    const CONFIGURATION: [u8; 39] = [
        9, 2, 39, 0, 1, 1, 0, 0x80, 250, 9, 4, 0, 0, 3, 0xff, 0xff, 0xff, 0, 7, 5, 0x81, 2, 0x00,
        0x02, 0, 7, 5, 0x02, 2, 0x00, 0x02, 0, 7, 5, 0x03, 2, 0x40, 0x00, 0,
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
    fn read_configuration_returns_the_configuration_the_device_reports_active() {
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
}
