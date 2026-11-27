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
