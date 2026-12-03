use crate::transport::{Fault, Transport};
use hci::command::Opcode;

const REPLIES: usize = 4;
const PARAMS: usize = 16;

pub const LOCAL_BROADCOM: [u8; 9] = [0x00, 0x06, 0x34, 0x12, 0x06, 0x0F, 0x00, 0x78, 0x56];

struct Canned {
    opcode: Opcode,
    params: [u8; PARAMS],
    len: usize,
}

#[derive(Default)]
pub struct Controller {
    replies: [Option<Canned>; REPLIES],
    pending: Option<([u8; 64], usize)>,
    pub silent: bool,
    pub noise: bool,
}

impl Controller {
    pub fn answer(mut self, opcode: Opcode, params: &[u8]) -> Self {
        let mut canned = Canned {
            opcode,
            params: [0; PARAMS],
            len: params.len(),
        };
        canned.params[..params.len()].copy_from_slice(params);
        if let Some(slot) = self.replies.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(canned);
        }
        self
    }
}

impl Transport for Controller {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let opcode = Opcode(u16::from_le_bytes([packet[0], packet[1]]));
        if self.silent {
            return Ok(());
        }
        let Some(canned) = self
            .replies
            .iter()
            .flatten()
            .find(|canned| canned.opcode == opcode)
        else {
            return Ok(());
        };
        let [lo, hi] = opcode.0.to_le_bytes();
        let mut event = [0u8; 64];
        event[..5].copy_from_slice(&[0x0E, 3 + canned.len as u8, 1, lo, hi]);
        event[5..5 + canned.len].copy_from_slice(&canned.params[..canned.len]);
        self.pending = Some((event, 5 + canned.len));
        Ok(())
    }

    fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
        if self.noise {
            out[..3].copy_from_slice(&[0x01, 0x01, 0x00]);
            return Ok(3);
        }
        let (event, len) = self.pending.take().ok_or(Fault::Timeout)?;
        out[..len].copy_from_slice(&event[..len]);
        Ok(len)
    }

    fn send_acl(&mut self, _: &[u8]) -> Result<(), Fault> {
        Err(Fault::Stalled)
    }

    fn receive_acl(&mut self, _: &mut [u8], _: u32) -> Result<usize, Fault> {
        Err(Fault::Timeout)
    }

    fn pause(&mut self, _: u32) {}

    fn now_ms(&mut self) -> u64 {
        0
    }
}

impl<T: Transport> Transport for &mut T {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        (**self).send_command(packet)
    }

    fn receive_event(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        (**self).receive_event(out, timeout_ms)
    }

    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault> {
        (**self).send_acl(packet)
    }

    fn receive_acl(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        (**self).receive_acl(out, timeout_ms)
    }

    fn pause(&mut self, milliseconds: u32) {
        (**self).pause(milliseconds);
    }

    fn now_ms(&mut self) -> u64 {
        (**self).now_ms()
    }
}
