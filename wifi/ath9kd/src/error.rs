use crate::transport::Fault;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transport(Fault),
    EmptyFirmware,
    FirmwareTooLarge,
    Malformed,
    Refused(u8),
    BadEndpoint(u8),
    NoReply,
    TooLong,
    Version { major: u16, minor: u16 },
    Chip { version: u32, revision: u32 },
    Timeout(u32),
    Eeprom,
}
