pub use usbgrant::descriptor::Endpoint;
use usbgrant::descriptor::{
    ENDPOINT_BULK, ENDPOINT_IN, ENDPOINT_INTERRUPT, Interface, TYPE_ENDPOINT, TYPE_INTERFACE, walk,
};

pub const CLASS_COMMUNICATIONS: u8 = 0x02;
pub const CLASS_DATA: u8 = 0x0A;
pub const SUBCLASS_ECM: u8 = 0x06;
pub const SUBCLASS_NCM: u8 = 0x0D;

const TYPE_CS_INTERFACE: u8 = 0x24;
const CS_UNION: u8 = 0x06;
const CS_ETHERNET: u8 = 0x0F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ecm,
    Ncm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    pub kind: Kind,
    pub control: u8,
    pub data: u8,
    pub data_alternate: u8,
    pub notify: Option<Endpoint>,
    pub bulk_in: Endpoint,
    pub bulk_out: Endpoint,
    pub mac_string: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Malformed,
    NoFunction,
    NoEthernetDescriptor,
    NoDataEndpoints,
}

#[derive(Default)]
struct Draft {
    kind: Option<Kind>,
    control: u8,
    union_data: Option<u8>,
    mac_string: Option<u8>,
    notify: Option<Endpoint>,
    data: Option<(u8, u8)>,
    bulk_in: Option<Endpoint>,
    bulk_out: Option<Endpoint>,
}

fn notice_interface(draft: &mut Draft, seen: Interface) {
    let kind = match (seen.class, seen.subclass) {
        (CLASS_COMMUNICATIONS, SUBCLASS_ECM) => Some(Kind::Ecm),
        (CLASS_COMMUNICATIONS, SUBCLASS_NCM) => Some(Kind::Ncm),
        _ => None,
    };
    if let Some(kind) = kind
        && draft.kind.is_none()
    {
        draft.kind = Some(kind);
        draft.control = seen.number;
    }
}

fn notice_endpoint(draft: &mut Draft, seen: Interface, found: Endpoint, transfer: u8) {
    let inbound = found.address & ENDPOINT_IN != 0;
    match (
        seen.class,
        transfer,
        draft.kind.is_some() && seen.number == draft.control,
    ) {
        (CLASS_COMMUNICATIONS, ENDPOINT_INTERRUPT, true) if inbound && seen.alternate == 0 => {
            draft.notify.get_or_insert(found);
        }
        (CLASS_DATA, ENDPOINT_BULK, _) if seen.alternate != 0 => {
            let wanted = match draft.data {
                None => true,
                Some(data) => data == (seen.number, seen.alternate),
            };
            if !wanted {
                return;
            }
            draft.data = Some((seen.number, seen.alternate));
            let slot = if inbound {
                &mut draft.bulk_in
            } else {
                &mut draft.bulk_out
            };
            slot.get_or_insert(found);
        }
        _ => {}
    }
}

fn notice_functional(draft: &mut Draft, seen: Interface, bytes: &[u8]) {
    if draft.kind.is_none() || seen.number != draft.control {
        return;
    }
    match bytes.get(2) {
        Some(&CS_ETHERNET) if bytes.len() >= 5 => {
            draft.mac_string.get_or_insert(bytes[3]);
        }
        Some(&CS_UNION) if bytes.len() >= 5 => {
            draft.union_data.get_or_insert(bytes[4]);
        }
        _ => {}
    }
}
pub fn parse(configuration: &[u8]) -> Result<Function, Error> {
    let mut draft = Draft::default();
    let mut seen = None;
    for item in walk(configuration) {
        let item = item.map_err(|_| Error::Malformed)?;
        match (item.kind, seen) {
            (TYPE_INTERFACE, _) => {
                if let Some(found) = item.interface() {
                    notice_interface(&mut draft, found);
                    seen = Some(found);
                }
            }
            (TYPE_ENDPOINT, Some(found)) => {
                if let (Some(endpoint), Some(transfer)) = (item.endpoint(), item.transfer()) {
                    notice_endpoint(&mut draft, found, endpoint, transfer);
                }
            }
            (TYPE_CS_INTERFACE, Some(found)) => notice_functional(&mut draft, found, item.bytes),
            _ => {}
        }
    }
    let kind = draft.kind.ok_or(Error::NoFunction)?;
    let mac_string = draft.mac_string.ok_or(Error::NoEthernetDescriptor)?;
    let (Some((data, data_alternate)), Some(bulk_in), Some(bulk_out)) =
        (draft.data, draft.bulk_in, draft.bulk_out)
    else {
        return Err(Error::NoDataEndpoints);
    };
    if draft.union_data.is_some_and(|named| named != data) {
        return Err(Error::NoDataEndpoints);
    }
    Ok(Function {
        kind,
        control: draft.control,
        data,
        data_alternate,
        notify: draft.notify,
        bulk_in,
        bulk_out,
        mac_string,
    })
}
pub fn mac_from_string(descriptor: &[u8]) -> Option<[u8; 6]> {
    let length = usize::from(*descriptor.first()?);
    let text = descriptor.get(2..length.min(descriptor.len()))?;
    if text.len() != 24 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (index, pair) in text.as_chunks::<4>().0.iter().enumerate() {
        let high = digit(pair[0], pair[1])?;
        let low = digit(pair[2], pair[3])?;
        mac[index] = high << 4 | low;
    }
    Some(mac)
}

fn digit(low: u8, high: u8) -> Option<u8> {
    if high != 0 {
        return None;
    }
    match low {
        b'0'..=b'9' => Some(low - b'0'),
        b'a'..=b'f' => Some(low - b'a' + 10),
        b'A'..=b'F' => Some(low - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{MAC, configuration, function, mac_string};

    #[test]
    fn an_ecm_configuration_yields_its_control_and_data_interfaces() {
        let found = parse(&configuration(0x06, 1)).unwrap();
        assert_eq!(found, function(Kind::Ecm));
    }

    #[test]
    fn a_cdc_subclass_0x0d_is_read_as_ncm() {
        let found = parse(&configuration(0x0D, 1)).unwrap();
        assert_eq!(found.kind, Kind::Ncm);
    }

    #[test]
    fn a_configuration_without_an_ethernet_functional_descriptor_is_refused() {
        let mut bytes = configuration(0x06, 1);
        bytes.drain(9 + 9 + 5 + 5..9 + 9 + 5 + 5 + 13);
        let total = bytes.len() as u16;
        bytes[2..4].copy_from_slice(&total.to_le_bytes());
        assert_eq!(parse(&bytes), Err(Error::NoEthernetDescriptor));
    }

    #[test]
    fn a_union_naming_another_data_interface_is_refused() {
        let mut bytes = configuration(0x06, 1);
        bytes[9 + 9 + 5 + 4] = 7;
        assert_eq!(parse(&bytes), Err(Error::NoDataEndpoints));
    }

    #[test]
    fn a_descriptor_that_runs_past_the_buffer_is_malformed() {
        let mut bytes = configuration(0x06, 1);
        bytes.truncate(bytes.len() - 3);
        assert_eq!(parse(&bytes), Err(Error::Malformed));
    }

    #[test]
    fn a_mac_string_in_utf16_hex_is_read_back() {
        assert_eq!(mac_from_string(&mac_string()), Some(MAC));
    }

    #[test]
    fn a_mac_string_with_a_non_hex_digit_is_refused() {
        let mut bytes = mac_string();
        bytes[2] = b'z';
        assert_eq!(mac_from_string(&bytes), None);
    }
}
