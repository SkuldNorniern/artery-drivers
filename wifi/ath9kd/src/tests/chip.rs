use crate::chip::{self, Chip};
use crate::error::Error;
use crate::fake::Device;
use crate::fixtures::connected;

#[test]
fn ar9271_revision_register_decodes_to_chip_version_and_revision() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x4020, 0x0014_01FF);
    assert_eq!(
        chip::identify(&mut wmi),
        Ok(Chip {
            version: 0x140,
            revision: 1
        })
    );
}

#[test]
fn short_revision_register_decodes_version_and_revision_nibbles() {
    assert_eq!(
        chip::decode(0x0000_00C2),
        Chip {
            version: 0xC,
            revision: 2
        }
    );
}

#[test]
fn chip_other_than_ar9271_is_refused_with_its_version() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x4020, 0x0000_00C2);
    assert_eq!(
        chip::identify(&mut wmi),
        Err(Error::Chip {
            version: 0xC,
            revision: 2
        })
    );
}

#[test]
fn unreadable_revision_register_is_refused() {
    let device = Device::new();
    let mut wmi = connected(&device);
    device.state().registers.insert(0x4020, u32::MAX);
    assert_eq!(chip::identify(&mut wmi), Err(Error::Malformed));
}
