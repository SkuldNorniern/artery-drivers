use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const REVISION_REGISTER: u32 = 0x4020;
const ID_MASK: u32 = 0xFF;
const ID_EXTENDED: u32 = 0xFF;
const VERSION_SHORT: u32 = 0xF0;
const REVISION_SHORT: u32 = 0x07;
const VERSION_EXTENDED: u32 = 0xFFFC_0000;
const VERSION_EXTENDED_SHIFT: u32 = 12;
const REVISION_EXTENDED: u32 = 0x0F00;
const UNREADABLE: u32 = u32::MAX;
const AR9271: u32 = 0x140;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chip {
    pub version: u32,
    pub revision: u32,
}

pub fn decode(register: u32) -> Chip {
    if register & ID_MASK == ID_EXTENDED {
        Chip {
            version: (register & VERSION_EXTENDED) >> VERSION_EXTENDED_SHIFT,
            revision: (register & REVISION_EXTENDED) >> 8,
        }
    } else {
        Chip {
            version: (register & VERSION_SHORT) >> 4,
            revision: register & REVISION_SHORT,
        }
    }
}

pub fn identify<T: Transport>(wmi: &mut Wmi<T>) -> Result<Chip, Error> {
    let register = wmi.read(REVISION_REGISTER)?;
    if register == UNREADABLE {
        return Err(Error::Malformed);
    }
    let chip = decode(register);
    if chip.version != AR9271 {
        return Err(Error::Chip {
            version: chip.version,
            revision: chip.revision,
        });
    }
    Ok(chip)
}
