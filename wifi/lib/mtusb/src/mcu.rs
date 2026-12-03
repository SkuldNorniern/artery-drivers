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

#[cfg(test)]
mod tests {
    use super::{Endpoints, Error, Mcu, PAYLOAD_MAX};
    use crate::fake::{COMMAND, Event, RESPONSE, Scripted};

    fn mcu() -> Mcu {
        Mcu::new(Endpoints {
            command: COMMAND,
            response: RESPONSE,
        })
    }

    fn answer(usb: &mut Scripted, sequence: u8, kind: u32) {
        usb.responses.push_back(
            ((u32::from(sequence) << 16) | (kind << 20))
                .to_le_bytes()
                .to_vec(),
        );
    }

    #[test]
    fn an_answered_command_returns_once_its_matching_done_event_arrives() {
        let mut usb = Scripted::default();
        let mut mcu = mcu();
        mcu.send(&mut usb, 31, &[0; 8], true).unwrap();
        assert_eq!(usb.commands(31).len(), 1);
        assert!(usb.responses.is_empty());
    }

    #[test]
    fn an_unanswered_command_is_sent_with_sequence_zero_and_never_waits() {
        let mut usb = Scripted {
            silent_mcu: true,
            ..Scripted::default()
        };
        let mut mcu = mcu();
        mcu.send(&mut usb, 1, &[0; 8], false).unwrap();
        assert_eq!(usb.slept_us, 0);
        assert_eq!(usb.commands(1).len(), 1);
    }

    #[test]
    fn answered_sequences_skip_zero_across_the_four_bit_wrap() {
        let mut usb = Scripted::default();
        let mut mcu = mcu();
        for _ in 0..40 {
            mcu.send(&mut usb, 12, &[0; 8], true).unwrap();
        }
        assert_eq!(usb.commands(12).len(), 40);
    }

    #[test]
    fn a_silent_firmware_fails_the_command_after_five_timed_out_attempts() {
        let mut usb = Scripted {
            silent_mcu: true,
            ..Scripted::default()
        };
        let mut mcu = mcu();
        assert_eq!(
            mcu.send(&mut usb, 31, &[0; 8], true),
            Err(Error::NoResponse)
        );
        assert_eq!(usb.slept_us, 5 * 300 * 1000);
    }

    #[test]
    fn a_done_event_for_another_sequence_is_skipped_until_the_matching_one_arrives() {
        let mut usb = Scripted {
            silent_mcu: true,
            ..Scripted::default()
        };
        answer(&mut usb, 9, 0);
        answer(&mut usb, 1, 1);
        answer(&mut usb, 1, 0);
        let mut mcu = mcu();
        assert_eq!(mcu.send(&mut usb, 31, &[0; 8], true), Ok(()));
    }

    #[test]
    fn an_oversized_payload_is_refused_before_any_frame_is_sent() {
        let mut usb = Scripted::default();
        let mut mcu = mcu();
        let long = [0u8; PAYLOAD_MAX + 4];
        assert_eq!(mcu.send(&mut usb, 12, &long, false), Err(Error::TooLong));
        assert!(
            usb.events
                .iter()
                .all(|event| !matches!(event, Event::Command(..)))
        );
    }
}
