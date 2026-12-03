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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::fake::Device;
    use crate::fixtures::connected;

    #[test]
    fn revision_register_decodes_to_the_chip_version_and_revision() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x4020, 0x0014_01FF);
        assert_eq!(
            identify(&mut wmi),
            Ok(Chip {
                version: 0x140,
                revision: 1
            })
        );
    }

    #[test]
    fn revision_nibbles_decode_to_the_version_and_revision() {
        assert_eq!(
            decode(0x0000_00C2),
            Chip {
                version: 0xC,
                revision: 2
            }
        );
    }

    #[test]
    fn chip_that_is_not_an_ar9271_is_refused_with_its_version() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x4020, 0x0000_00C2);
        assert_eq!(
            identify(&mut wmi),
            Err(Error::Chip {
                version: 0xC,
                revision: 2
            })
        );
    }

    #[test]
    fn unreadable_revision_register_is_refused_as_malformed() {
        let device = Device::new();
        let mut wmi = connected(&device);
        device.state().registers.insert(0x4020, u32::MAX);
        assert_eq!(identify(&mut wmi), Err(Error::Malformed));
    }
}
