use crate::link::{Error as LinkError, Link};
use crate::transport::Transport;
use hci::command::Opcode;

pub const WRITE_RAM: Opcode = Opcode::new(0x3F, 0x04C);
pub const LAUNCH_RAM: Opcode = Opcode::new(0x3F, 0x04E);

const RECORD_HEADER: usize = 3;
const REPLY_CAPACITY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Truncated,
    NoLaunch,
}

impl Error {
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Truncated => "truncated image",
            Self::NoLaunch => "no launch record",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub opcode: Opcode,
    pub params: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Image(Error),
    Link(LinkError),
}

pub fn records(image: &[u8]) -> Records<'_> {
    Records { rest: image }
}

pub struct Records<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let parsed = self.rest.get(..RECORD_HEADER).and_then(|header| {
            let opcode = Opcode(u16::from_le_bytes([header[0], header[1]]));
            let end = RECORD_HEADER + usize::from(header[2]);
            self.rest
                .get(RECORD_HEADER..end)
                .map(|params| (Record { opcode, params }, end))
        });
        match parsed {
            Some((record, end)) => {
                self.rest = &self.rest[end..];
                Some(Ok(record))
            }
            None => {
                self.rest = &[];
                Some(Err(Error::Truncated))
            }
        }
    }
}

pub fn validate(image: &[u8]) -> Result<(), Error> {
    let mut last = None;
    for record in records(image) {
        last = Some(record?.opcode);
    }
    (last == Some(LAUNCH_RAM))
        .then_some(())
        .ok_or(Error::NoLaunch)
}

pub fn apply<T: Transport>(
    link: &mut Link<T>,
    image: &[u8],
    log: &mut dyn FnMut(&str, &str),
) -> Result<usize, Failure> {
    if let Err(error) = validate(image) {
        let step = if error == Error::NoLaunch {
            "launch"
        } else {
            "ram"
        };
        log(step, error.reason());
        return Err(Failure::Image(error));
    }
    let mut reply = [0u8; REPLY_CAPACITY];
    let mut sent = 0;
    for record in records(image) {
        let record = record.map_err(Failure::Image)?;
        let launch = record.opcode == LAUNCH_RAM;
        let step = if launch { "launch" } else { "ram" };
        if launch {
            log("ram", "ok");
        }
        if let Err(error) = link.command(record.opcode, record.params, &mut reply) {
            log(step, error.reason());
            return Err(Failure::Link(error));
        }
        if launch {
            log("launch", "ok");
        }
        sent += 1;
    }
    Ok(sent)
}
