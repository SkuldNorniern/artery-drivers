use hci::command::Opcode;
use hcilink::link::{Error as LinkError, Link};
use hcilink::transport::Transport;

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

#[cfg(test)]
mod tests {
    use super::*;
    use hcilink::transport::Fault;

    const SENT: usize = 8;
    const IMAGE: [u8; 21] = [
        0x4C, 0xFC, 0x04, 0x00, 0x10, 0xAA, 0xBB, 0x4C, 0xFC, 0x04, 0x04, 0x00, 0x00, 0x00, 0x4E,
        0xFC, 0x04, 0x00, 0x00, 0x00, 0x00,
    ];

    struct Recorder {
        sent: [u16; SENT],
        count: usize,
        refuse_at: Option<usize>,
        pending: Option<[u8; 6]>,
    }

    impl Recorder {
        fn new(refuse_at: Option<usize>) -> Self {
            Self {
                sent: [0; SENT],
                count: 0,
                refuse_at,
                pending: None,
            }
        }

        fn opcodes(&self) -> &[u16] {
            &self.sent[..self.count]
        }
    }

    impl Transport for Recorder {
        fn now_ms(&mut self) -> u64 {
            0
        }

        fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
            let opcode = u16::from_le_bytes([packet[0], packet[1]]);
            if let Some(slot) = self.sent.get_mut(self.count) {
                *slot = opcode;
            }
            let status = if self.refuse_at == Some(self.count) {
                0x0C
            } else {
                0x00
            };
            self.count += 1;
            let [lo, hi] = opcode.to_le_bytes();
            self.pending = Some([0x0E, 4, 1, lo, hi, status]);
            Ok(())
        }

        fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
            let event = self.pending.take().ok_or(Fault::Timeout)?;
            out[..event.len()].copy_from_slice(&event);
            Ok(event.len())
        }

        fn send_acl(&mut self, _: &[u8]) -> Result<(), Fault> {
            Err(Fault::Stalled)
        }

        fn pause(&mut self, _: u32) {}

        fn receive_acl(&mut self, _: &mut [u8], _: u32) -> Result<usize, Fault> {
            Err(Fault::Timeout)
        }
    }

    #[test]
    fn record_length_byte_splits_image_into_hci_commands() {
        let expected = [(WRITE_RAM.0, 4), (WRITE_RAM.0, 4), (LAUNCH_RAM.0, 4)];
        let mut seen = 0;
        for (record, want) in records(&IMAGE).zip(expected) {
            let record = record.expect("a well formed record");
            assert_eq!((record.opcode.0, record.params.len()), want);
            seen += 1;
        }
        assert_eq!(seen, expected.len());
    }

    #[test]
    fn truncated_record_refuses_image_before_any_command() {
        let cut = &IMAGE[..IMAGE.len() - 1];
        assert_eq!(validate(cut), Err(Error::Truncated));
        let mut controller = Recorder::new(None);
        let mut link = Link::new(&mut controller);
        assert_eq!(
            apply(&mut link, cut, &mut |_, _| {}),
            Err(Failure::Image(Error::Truncated))
        );
        assert_eq!(controller.count, 0);
    }

    #[test]
    fn records_reach_controller_in_file_order() {
        let mut controller = Recorder::new(None);
        let mut link = Link::new(&mut controller);
        assert_eq!(apply(&mut link, &IMAGE, &mut |_, _| {}), Ok(3));
        assert_eq!(
            controller.opcodes(),
            &[WRITE_RAM.0, WRITE_RAM.0, LAUNCH_RAM.0]
        );
    }

    #[test]
    fn refused_record_stops_download_before_later_records() {
        let mut controller = Recorder::new(Some(1));
        let mut link = Link::new(&mut controller);
        assert_eq!(
            apply(&mut link, &IMAGE, &mut |_, _| {}),
            Err(Failure::Link(LinkError::Status {
                opcode: Opcode(WRITE_RAM.0),
                status: 0x0C,
            }))
        );
        assert_eq!(controller.opcodes(), &[WRITE_RAM.0, WRITE_RAM.0]);
    }

    #[test]
    fn image_without_launch_record_sends_no_command() {
        let mut controller = Recorder::new(None);
        let mut link = Link::new(&mut controller);
        assert_eq!(
            apply(&mut link, &IMAGE[..7], &mut |_, _| {}),
            Err(Failure::Image(Error::NoLaunch))
        );
        assert_eq!(controller.count, 0);
    }
}
