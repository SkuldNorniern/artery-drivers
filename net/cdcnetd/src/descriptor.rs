pub const CLASS_COMMUNICATIONS: u8 = 0x02;
pub const CLASS_DATA: u8 = 0x0A;
pub const SUBCLASS_ECM: u8 = 0x06;
pub const SUBCLASS_NCM: u8 = 0x0D;

const TYPE_INTERFACE: u8 = 4;
const TYPE_ENDPOINT: u8 = 5;
const TYPE_CS_INTERFACE: u8 = 0x24;
const CS_UNION: u8 = 0x06;
const CS_ETHERNET: u8 = 0x0F;
const ENDPOINT_IN: u8 = 0x80;
const ENDPOINT_TYPE_MASK: u8 = 0x03;
const ENDPOINT_BULK: u8 = 2;
const ENDPOINT_INTERRUPT: u8 = 3;
const ENDPOINT_MAX_PACKET_MASK: u16 = 0x7FF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ecm,
    Ncm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub address: u8,
    pub max_packet: u16,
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

#[derive(Clone, Copy)]
struct Seen {
    number: u8,
    alternate: u8,
    class: u8,
    subclass: u8,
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

fn endpoint(bytes: &[u8]) -> Endpoint {
    Endpoint {
        address: bytes[2],
        max_packet: u16::from_le_bytes([bytes[4], bytes[5]]) & ENDPOINT_MAX_PACKET_MASK,
    }
}

fn notice_interface(draft: &mut Draft, seen: Seen) {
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

fn notice_endpoint(draft: &mut Draft, seen: Seen, bytes: &[u8]) {
    let found = endpoint(bytes);
    let inbound = found.address & ENDPOINT_IN != 0;
    match (
        seen.class,
        bytes[3] & ENDPOINT_TYPE_MASK,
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

fn notice_functional(draft: &mut Draft, seen: Seen, bytes: &[u8]) {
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
    let mut rest = configuration;
    while let Some(&length) = rest.first() {
        let length = usize::from(length);
        if length < 2 || length > rest.len() {
            return Err(Error::Malformed);
        }
        let bytes = &rest[..length];
        rest = &rest[length..];
        match (bytes[1], seen) {
            (TYPE_INTERFACE, _) if length >= 9 => {
                let found = Seen {
                    number: bytes[2],
                    alternate: bytes[3],
                    class: bytes[5],
                    subclass: bytes[6],
                };
                notice_interface(&mut draft, found);
                seen = Some(found);
            }
            (TYPE_ENDPOINT, Some(found)) if length >= 7 => {
                notice_endpoint(&mut draft, found, bytes)
            }
            (TYPE_CS_INTERFACE, Some(found)) => notice_functional(&mut draft, found, bytes),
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
