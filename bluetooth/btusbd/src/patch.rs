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
    records(image).try_for_each(|record| record.map(drop))
}

pub fn apply<T: Transport>(link: &mut Link<T>, image: &[u8]) -> Result<usize, Failure> {
    validate(image).map_err(Failure::Image)?;
    let mut reply = [0u8; REPLY_CAPACITY];
    let mut sent = 0;
    for record in records(image) {
        let record = record.map_err(Failure::Image)?;
        link.command(record.opcode, record.params, &mut reply)
            .map_err(Failure::Link)?;
        sent += 1;
    }
    Ok(sent)
}
