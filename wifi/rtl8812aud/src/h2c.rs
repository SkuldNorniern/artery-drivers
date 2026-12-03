use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

const STATUS: u16 = 0x01CC;
const BOX_ADDRESS: [u16; 4] = [0x01D0, 0x01D4, 0x01D8, 0x01DC];
const BOX_EXTENSION_ADDRESS: [u16; 4] = [0x01F0, 0x01F4, 0x01F8, 0x01FC];
const WAIT_LIMIT: u32 = 3000;

const CMD_MEDIA_STATUS: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Busy,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

pub type Packet = [u8; 8];

#[derive(Debug, Default)]
pub struct Mailbox {
    next: usize,
}

impl Mailbox {
    pub fn send<B: Control>(
        &mut self,
        registers: &mut Registers<B>,
        packet: &Packet,
    ) -> Result<(), Error> {
        let box_index = self.next;
        let mut ready = false;
        for _ in 0..WAIT_LIMIT {
            let mut status = [0u8; 1];
            registers.read(STATUS, &mut status)?;
            if status[0] & (1 << box_index) == 0 {
                ready = true;
                break;
            }
        }
        if !ready {
            return Err(Error::Busy);
        }
        let (low, high) = packet.split_at(4);
        registers.write(BOX_EXTENSION_ADDRESS[box_index], high)?;
        registers.write(BOX_ADDRESS[box_index], low)?;
        self.next = (self.next + 1) % BOX_ADDRESS.len();
        Ok(())
    }
}

pub fn media_status(connected: bool, mac_id: u8) -> Packet {
    [CMD_MEDIA_STATUS, u8::from(connected), mac_id, 0, 0, 0, 0, 0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;

    #[test]
    fn send_writes_the_box_extension_before_the_box() {
        let mut device = Device::default();
        let mut mailbox = Mailbox::default();
        mailbox
            .send(&mut Registers::new(&mut device), &media_status(true, 0))
            .expect("send");
        let write_to = |low: u8| {
            device
                .setups
                .iter()
                .position(|setup| setup[1] == 0x05 && setup[2] == low)
        };
        let extension = write_to(0xF0).expect("extension write");
        let boxed = write_to(0xD0).expect("box write");
        assert!(extension < boxed);
    }

    #[test]
    fn mailbox_rotates_to_the_next_box_for_each_command() {
        let mut device = Device::default();
        let mut mailbox = Mailbox::default();
        mailbox
            .send(&mut Registers::new(&mut device), &media_status(true, 0))
            .expect("first");
        mailbox
            .send(&mut Registers::new(&mut device), &media_status(false, 3))
            .expect("second");
        assert_eq!(device.registers.get(&0x01D4).copied(), Some(0x01));
        assert_eq!(device.registers.get(&0x01D6).copied(), Some(3));
    }

    #[test]
    fn send_refuses_a_box_the_firmware_has_not_freed_without_writing_it() {
        let mut device = Device::default();
        device.registers.insert(STATUS, 0x01);
        let mut mailbox = Mailbox::default();
        assert_eq!(
            mailbox.send(&mut Registers::new(&mut device), &media_status(true, 0)),
            Err(Error::Busy)
        );
        assert!(device.setups.iter().all(|setup| setup[2] != 0xD0));
    }
}
