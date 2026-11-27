use crate::descriptor::{self, Function, Kind};
use crate::ncm;
use usbgrant::bus::{Control, setup};
use usbgrant::descriptor::{self as usb, CONFIGURATION_BYTES_MAX, read_configuration};

const REQUEST_DEVICE_TO_HOST: u8 = 0x80;
const REQUEST_CLASS_INTERFACE_IN: u8 = 0xA1;
const REQUEST_CLASS_INTERFACE_OUT: u8 = 0x21;
const GET_DESCRIPTOR: u8 = 0x06;
const SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
const GET_NTB_PARAMETERS: u8 = 0x80;
const SET_NTB_INPUT_SIZE: u8 = 0x86;
const DESCRIPTOR_STRING: u16 = 0x0300;
const STRING_BYTES: usize = 26;
const DEFAULT_LANGUAGE: u16 = 0x0409;
const PACKET_FILTER: u16 = 0x001C;
const NTB_INPUT_BYTES_MAX: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Descriptor(descriptor::Error),
    NoConfiguration,
    NoAddress,
    Parameters,
}

impl From<usb::Error> for Error {
    fn from(error: usb::Error) -> Self {
        match error {
            usb::Error::Transfer => Self::Transfer,
            usb::Error::NoConfiguration => Self::NoConfiguration,
            usb::Error::Malformed | usb::Error::NoBulk => {
                Self::Descriptor(descriptor::Error::Malformed)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attached {
    pub function: Function,
    pub mac: [u8; 6],
    pub limits: Option<ncm::Parameters>,
    pub in_size: usize,
}

fn read<C: Control>(
    control: &mut C,
    value: u16,
    index: u16,
    out: &mut [u8],
) -> Result<usize, Error> {
    let setup = setup(
        REQUEST_DEVICE_TO_HOST,
        GET_DESCRIPTOR,
        value,
        index,
        out.len() as u16,
    );
    control.control(setup, out).map_err(|_| Error::Transfer)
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
        bytes.len() as u16,
    );
    match control.control(query, &mut bytes) {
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
        size.len() as u16,
    );
    control
        .control(resize, &mut size)
        .map_err(|_| Error::Parameters)?;
    Ok((limits, in_size as usize))
}
pub fn attach<C: Control>(control: &mut C) -> Result<Attached, Error> {
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(control, &mut buffer)?;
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
    let _ = control.control(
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
