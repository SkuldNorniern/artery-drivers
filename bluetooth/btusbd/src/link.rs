use crate::transport::{Fault, Transport};
use hci::Error as PacketError;
use hci::command::{self, Opcode};
use hci::event::{self, Event};

const COMMAND_CAPACITY: usize = 4 + u8::MAX as usize;
const EVENT_CAPACITY: usize = 2 + u8::MAX as usize;
const EVENTS_PER_COMMAND: usize = 16;
const EVENT_TIMEOUT_MS: u32 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transport(Fault),
    Packet(PacketError),
    Status { opcode: Opcode, status: u8 },
    NoReply,
    ReplyBuffer,
    Firmware,
}

impl Error {
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Transport(Fault::Timeout) => "timeout",
            Self::Transport(Fault::Stalled) => "stalled",
            Self::Transport(Fault::Disconnected) => "disconnected",
            Self::Packet(_) => "malformed",
            Self::Status { .. } => "refused",
            Self::NoReply => "no reply",
            Self::ReplyBuffer => "reply buffer too small",
            Self::Firmware => "bad firmware image",
        }
    }
}

pub struct Link<T> {
    transport: T,
}

impl<T: Transport> Link<T> {
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn pause(&mut self, milliseconds: u32) {
        self.transport.pause(milliseconds);
    }

    pub fn now_ms(&mut self) -> u64 {
        self.transport.now_ms()
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn send_only(&mut self, opcode: Opcode, params: &[u8]) -> Result<(), Error> {
        let mut packet = [0u8; COMMAND_CAPACITY];
        let len = command::encode(opcode, params, &mut packet).map_err(Error::Packet)?;
        self.transport
            .send_command(&packet[..len])
            .map_err(Error::Transport)
    }

    pub fn next_event<'a>(
        &mut self,
        out: &'a mut [u8],
        timeout_ms: u32,
    ) -> Result<Event<'a>, Error> {
        let len = self
            .transport
            .receive_event(out, timeout_ms)
            .map_err(Error::Transport)?;
        let bytes: &'a [u8] = out.get(..len).ok_or(Error::ReplyBuffer)?;
        event::parse(bytes).map_err(Error::Packet)
    }

    pub fn command(
        &mut self,
        opcode: Opcode,
        params: &[u8],
        reply: &mut [u8],
    ) -> Result<usize, Error> {
        self.send_only(opcode, params)?;
        for _ in 0..EVENTS_PER_COMMAND {
            let mut bytes = [0u8; EVENT_CAPACITY];
            let len = self
                .transport
                .receive_event(&mut bytes, EVENT_TIMEOUT_MS)
                .map_err(Error::Transport)?;
            match event::parse(&bytes[..len]).map_err(Error::Packet)? {
                Event::CommandComplete {
                    opcode: done,
                    params,
                    ..
                } if done == opcode => {
                    let &status = params
                        .first()
                        .ok_or(Error::Packet(PacketError::Truncated))?;
                    if status != 0 {
                        return Err(Error::Status { opcode, status });
                    }
                    let target = reply.get_mut(..params.len()).ok_or(Error::ReplyBuffer)?;
                    target.copy_from_slice(params);
                    return Ok(params.len());
                }
                Event::CommandStatus {
                    opcode: done,
                    status,
                    ..
                } if done == opcode => {
                    if status != 0 {
                        return Err(Error::Status { opcode, status });
                    }
                    return Ok(0);
                }
                _ => {}
            }
        }
        Err(Error::NoReply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Controller, LOCAL_BROADCOM};
    use hci::command;

    #[test]
    fn command_completion_parameters_fill_the_reply() {
        let mut link = Link::new(Controller::default().answer(command::RESET, &[0x00]));
        let mut reply = [0u8; 8];
        assert_eq!(link.command(command::RESET, &[], &mut reply), Ok(1));
        assert_eq!(reply[0], 0x00);
    }

    #[test]
    fn nonzero_completion_status_is_reported_with_its_opcode() {
        let mut link = Link::new(Controller::default().answer(command::RESET, &[0x0C]));
        let mut reply = [0u8; 8];
        assert_eq!(
            link.command(command::RESET, &[], &mut reply),
            Err(Error::Status {
                opcode: command::RESET,
                status: 0x0C,
            })
        );
    }

    #[test]
    fn silent_controller_surfaces_transport_timeout() {
        let mut controller = Controller::default();
        controller.silent = true;
        let mut link = Link::new(controller);
        let mut reply = [0u8; 8];
        assert_eq!(
            link.command(command::RESET, &[], &mut reply),
            Err(Error::Transport(Fault::Timeout))
        );
    }

    #[test]
    fn unrelated_events_are_bounded_by_the_event_budget() {
        let mut controller = Controller::default();
        controller.noise = true;
        let mut link = Link::new(controller);
        let mut reply = [0u8; 8];
        assert_eq!(
            link.command(command::RESET, &[], &mut reply),
            Err(Error::NoReply)
        );
    }

    #[test]
    fn reply_buffer_smaller_than_parameters_is_refused_not_truncated() {
        let mut link =
            Link::new(Controller::default().answer(command::READ_LOCAL_VERSION, &LOCAL_BROADCOM));
        let mut reply = [0u8; 2];
        assert_eq!(
            link.command(command::READ_LOCAL_VERSION, &[], &mut reply),
            Err(Error::ReplyBuffer)
        );
    }
}
