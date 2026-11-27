use crate::dma::{self, EVENT_COMMAND_DONE};
use usbgrant::bus::{Fault, Pipe, Pipes};

pub const PAYLOAD_MAX: usize = 192;
const FRAME_MAX: usize = dma::HEADER_BYTES + PAYLOAD_MAX + dma::TRAILER_BYTES;
const RESPONSE_BYTES: usize = 1024;
const RESPONSE_TIMEOUT_MS: u32 = 300;
const RESPONSE_ATTEMPTS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    TooLong,
    NoResponse,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub command: u8,
    pub response: u8,
}

pub struct Mcu {
    endpoints: Endpoints,
    counter: u8,
}

impl Mcu {
    pub const fn new(endpoints: Endpoints) -> Self {
        Self {
            endpoints,
            counter: 0,
        }
    }

    pub fn send<U: Pipes>(
        &mut self,
        usb: &mut U,
        command: u8,
        payload: &[u8],
        answered: bool,
    ) -> Result<(), Error> {
        if payload.len() > PAYLOAD_MAX {
            return Err(Error::TooLong);
        }
        let sequence = if answered { self.next_sequence() } else { 0 };
        let mut frame = [0u8; FRAME_MAX];
        let info = dma::command_info(dma::round4(payload.len()), sequence, command);
        let length = dma::wrap(&mut frame, info, payload).ok_or(Error::TooLong)?;
        usb.send(Pipe::bulk(self.endpoints.command), &frame[..length])?;
        if answered {
            self.await_done(usb, sequence)?;
        }
        Ok(())
    }

    fn next_sequence(&mut self) -> u8 {
        loop {
            self.counter = self.counter.wrapping_add(1) & 0xf;
            if self.counter != 0 {
                return self.counter;
            }
        }
    }

    fn await_done<U: Pipes>(&mut self, usb: &mut U, sequence: u8) -> Result<(), Error> {
        let mut response = [0u8; RESPONSE_BYTES];
        for _ in 0..RESPONSE_ATTEMPTS {
            let Ok(length) = usb.receive(
                Pipe::bulk(self.endpoints.response),
                &mut response,
                RESPONSE_TIMEOUT_MS,
            ) else {
                continue;
            };
            let Some(head) = response.get(..4).filter(|_| length >= 4) else {
                continue;
            };
            let word = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            if dma::event_sequence(word) == sequence && dma::event_type(word) == EVENT_COMMAND_DONE
            {
                return Ok(());
            }
        }
        Err(Error::NoResponse)
    }
}
