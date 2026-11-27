use crate::error::Error;
use crate::htc::{FRAMES_PER_REPLY, Htc, MAX_FRAME};
use crate::transport::Transport;

pub const HEADER_BYTES: usize = 4;
pub const MAX_PARAMS: usize = 62 * 8;
pub const EVENT_BIT: u16 = 0x1000;
pub const EVENT_FATAL: u16 = 0x1003;
pub const EVENT_BEACON_MISS: u16 = 0x1005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    GetFwVersion = 3,
    DisableInterrupts = 4,
    EnableInterrupts = 5,
    Initialize = 6,
    DrainTransmitAll = 11,
    StartReceive = 12,
    StopReceive = 13,
    FlushReceive = 14,
    SetMode = 15,
    NodeCreate = 16,
    NodeRemove = 17,
    VapRemove = 18,
    VapCreate = 19,
    RegRead = 20,
    RegWrite = 21,
    RateUpdate = 23,
    TargetUpdate = 24,
    RegRmw = 32,
}

pub fn encode(
    command: Command,
    sequence: u16,
    params: &[u8],
    out: &mut [u8],
) -> Result<usize, Error> {
    let total = HEADER_BYTES + params.len();
    if params.len() > MAX_PARAMS || out.len() < total {
        return Err(Error::TooLong);
    }
    out[0..2].copy_from_slice(&(command as u16).to_be_bytes());
    out[2..4].copy_from_slice(&sequence.to_be_bytes());
    out[HEADER_BYTES..total].copy_from_slice(params);
    Ok(total)
}

pub struct Reply<'a> {
    pub command: u16,
    pub sequence: u16,
    pub body: &'a [u8],
}

pub fn decode(payload: &[u8]) -> Result<Reply<'_>, Error> {
    if payload.len() < HEADER_BYTES {
        return Err(Error::Malformed);
    }
    Ok(Reply {
        command: u16::from_be_bytes([payload[0], payload[1]]),
        sequence: u16::from_be_bytes([payload[2], payload[3]]),
        body: &payload[HEADER_BYTES..],
    })
}

pub struct Wmi<T> {
    htc: Htc<T>,
    endpoint: u8,
    sequence: u16,
}

impl<T: Transport> Wmi<T> {
    pub const fn new(htc: Htc<T>, endpoint: u8) -> Self {
        Self {
            htc,
            endpoint,
            sequence: 0,
        }
    }

    pub fn transport(&mut self) -> &mut T {
        self.htc.transport()
    }

    pub const fn endpoint(&self) -> u8 {
        self.endpoint
    }

    pub fn send(&mut self, command: Command, params: &[u8]) -> Result<(), Error> {
        let mut status = [0u8; 4];
        self.command(command, params, &mut status).map(|_| ())
    }

    pub fn pause(&mut self, microseconds: u32) {
        self.htc.pause(microseconds);
    }

    pub fn command(
        &mut self,
        command: Command,
        params: &[u8],
        reply: &mut [u8],
    ) -> Result<usize, Error> {
        self.sequence = self.sequence.wrapping_add(1);
        let sequence = self.sequence;
        let mut body = [0u8; HEADER_BYTES + MAX_PARAMS];
        let total = encode(command, sequence, params, &mut body)?;
        self.htc.send(self.endpoint, &body[..total])?;
        for _ in 0..FRAMES_PER_REPLY {
            let mut buffer = [0u8; MAX_FRAME];
            let frame = self.htc.receive(&mut buffer)?;
            if frame.endpoint != self.endpoint {
                continue;
            }
            let answer = decode(frame.payload)?;
            if answer.command & EVENT_BIT != 0
                || answer.command != command as u16
                || answer.sequence != sequence
            {
                continue;
            }
            let count = answer.body.len().min(reply.len());
            reply[..count].copy_from_slice(&answer.body[..count]);
            return Ok(answer.body.len());
        }
        Err(Error::NoReply)
    }
}
