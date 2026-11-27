use crate::descriptor::{self, Function, Kind};
use crate::ncm;

const REQUEST_GET_STATUS_DEVICE_TO_HOST: u8 = 0x80;
const REQUEST_CLASS_INTERFACE_IN: u8 = 0xA1;
const REQUEST_CLASS_INTERFACE_OUT: u8 = 0x21;
const GET_DESCRIPTOR: u8 = 0x06;
const GET_CONFIGURATION: u8 = 0x08;
const SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
const GET_NTB_PARAMETERS: u8 = 0x80;
const SET_NTB_INPUT_SIZE: u8 = 0x86;
const DESCRIPTOR_DEVICE: u16 = 0x0100;
const DESCRIPTOR_CONFIGURATION: u16 = 0x0200;
const DESCRIPTOR_STRING: u16 = 0x0300;
const DEVICE_DESCRIPTOR_BYTES: usize = 18;
const CONFIGURATION_BYTES_MAX: usize = 512;
const STRING_BYTES: usize = 26;
const DEFAULT_LANGUAGE: u16 = 0x0409;
const PACKET_FILTER: u16 = 0x001C;
const NTB_INPUT_BYTES_MAX: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault;

pub trait Control {
    fn transfer(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault>;
    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Descriptor(descriptor::Error),
    NoConfiguration,
    NoAddress,
    Parameters,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attached {
    pub function: Function,
    pub mac: [u8; 6],
    pub limits: Option<ncm::Parameters>,
    pub in_size: usize,
}

fn setup(request_type: u8, request: u8, value: u16, index: u16, length: usize) -> [u8; 8] {
    let [value_low, value_high] = value.to_le_bytes();
    let [index_low, index_high] = index.to_le_bytes();
    let [length_low, length_high] = (length as u16).to_le_bytes();
    [
        request_type,
        request,
        value_low,
        value_high,
        index_low,
        index_high,
        length_low,
        length_high,
    ]
}

fn read<C: Control>(
    control: &mut C,
    value: u16,
    index: u16,
    out: &mut [u8],
) -> Result<usize, Error> {
    let setup = setup(
        REQUEST_GET_STATUS_DEVICE_TO_HOST,
        GET_DESCRIPTOR,
        value,
        index,
        out.len(),
    );
    control.transfer(setup, out).map_err(|_| Error::Transfer)
}

fn active_configuration<C: Control>(control: &mut C) -> Result<u8, Error> {
    let mut value = [0u8; 1];
    let setup = setup(
        REQUEST_GET_STATUS_DEVICE_TO_HOST,
        GET_CONFIGURATION,
        0,
        0,
        1,
    );
    match control.transfer(setup, &mut value) {
        Ok(1) => Ok(value[0]),
        _ => Err(Error::Transfer),
    }
}

fn read_configuration<C: Control>(
    control: &mut C,
    active: u8,
    buffer: &mut [u8; CONFIGURATION_BYTES_MAX],
) -> Result<usize, Error> {
    let mut device = [0u8; DEVICE_DESCRIPTOR_BYTES];
    read(control, DESCRIPTOR_DEVICE, 0, &mut device)?;
    for index in 0..u16::from(device[17]) {
        let mut head = [0u8; 9];
        read(control, DESCRIPTOR_CONFIGURATION | index, 0, &mut head)?;
        if head[5] != active {
            continue;
        }
        let total = usize::from(u16::from_le_bytes([head[2], head[3]]))
            .clamp(head.len(), CONFIGURATION_BYTES_MAX);
        return read(
            control,
            DESCRIPTOR_CONFIGURATION | index,
            0,
            &mut buffer[..total],
        );
    }
    Err(Error::NoConfiguration)
}

fn read_mac<C: Control>(control: &mut C, string: u8) -> Result<[u8; 6], Error> {
    let mut languages = [0u8; 4];
    let language = match read(control, DESCRIPTOR_STRING, 0, &mut languages) {
        Ok(4) => u16::from_le_bytes([languages[2], languages[3]]),
        _ => DEFAULT_LANGUAGE,
    };
    let mut text = [0u8; STRING_BYTES];
    let length = read(
        control,
        DESCRIPTOR_STRING | u16::from(string),
        language,
        &mut text,
    )?;
    descriptor::mac_from_string(&text[..length]).ok_or(Error::NoAddress)
}

fn configure_ncm<C: Control>(
    control: &mut C,
    function: &Function,
) -> Result<(ncm::Parameters, usize), Error> {
    let mut bytes = [0u8; ncm::PARAMETERS_BYTES];
    let query = setup(
        REQUEST_CLASS_INTERFACE_IN,
        GET_NTB_PARAMETERS,
        0,
        u16::from(function.control),
        bytes.len(),
    );
    match control.transfer(query, &mut bytes) {
        Ok(count) if count >= ncm::PARAMETERS_BYTES => {}
        _ => return Err(Error::Parameters),
    }
    let limits = ncm::parameters(&bytes).ok_or(Error::Parameters)?;
    let in_size = limits.in_max.clamp(1, NTB_INPUT_BYTES_MAX);
    let mut size = in_size.to_le_bytes();
    let resize = setup(
        REQUEST_CLASS_INTERFACE_OUT,
        SET_NTB_INPUT_SIZE,
        0,
        u16::from(function.control),
        size.len(),
    );
    control
        .transfer(resize, &mut size)
        .map_err(|_| Error::Parameters)?;
    Ok((limits, in_size as usize))
}
pub fn attach<C: Control>(control: &mut C) -> Result<Attached, Error> {
    let active = active_configuration(control)?;
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(control, active, &mut buffer)?;
    let function = descriptor::parse(&buffer[..length]).map_err(Error::Descriptor)?;
    let mac = read_mac(control, function.mac_string)?;
    let (limits, in_size) = match function.kind {
        Kind::Ncm => {
            let (limits, in_size) = configure_ncm(control, &function)?;
            (Some(limits), in_size)
        }
        Kind::Ecm => (None, 0),
    };
    control
        .set_alternate(function.data, function.data_alternate)
        .map_err(|_| Error::Transfer)?;
    let _ = control.transfer(
        setup(
            REQUEST_CLASS_INTERFACE_OUT,
            SET_ETHERNET_PACKET_FILTER,
            PACKET_FILTER,
            u16::from(function.control),
            0,
        ),
        &mut [],
    );
    Ok(Attached {
        function,
        mac,
        limits,
        in_size,
    })
}
