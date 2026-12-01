use crate::link::{Error as LinkError, Link};
use crate::patch::{self, Error, Failure, LAUNCH_RAM, WRITE_RAM};
use crate::transport::{Fault, Transport};
use hci::command::Opcode;

const SENT: usize = 8;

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

const IMAGE: [u8; 21] = [
    0x4C, 0xFC, 0x04, 0x00, 0x10, 0xAA, 0xBB, //
    0x4C, 0xFC, 0x04, 0x04, 0x00, 0x00, 0x00, //
    0x4E, 0xFC, 0x04, 0x00, 0x00, 0x00, 0x00,
];

#[test]
fn records_split_by_their_length_byte_in_file_order() {
    let expected = [(WRITE_RAM.0, 4), (WRITE_RAM.0, 4), (LAUNCH_RAM.0, 4)];
    let mut seen = 0;
    for (record, want) in patch::records(&IMAGE).zip(expected) {
        let record = record.expect("a well formed record");
        assert_eq!((record.opcode.0, record.params.len()), want);
        seen += 1;
    }
    assert_eq!(seen, expected.len());
}

#[test]
fn a_record_cut_short_refuses_the_whole_image_before_any_command() {
    let cut = &IMAGE[..IMAGE.len() - 1];
    assert_eq!(patch::validate(cut), Err(Error::Truncated));
    let mut controller = Recorder::new(None);
    let mut link = Link::new(&mut controller);
    assert_eq!(
        patch::apply(&mut link, cut, &mut |_, _| {}),
        Err(Failure::Image(Error::Truncated))
    );
    assert_eq!(controller.count, 0);
}

#[test]
fn every_record_reaches_the_controller_in_file_order() {
    let mut controller = Recorder::new(None);
    let mut link = Link::new(&mut controller);
    assert_eq!(patch::apply(&mut link, &IMAGE, &mut |_, _| {}), Ok(3));
    assert_eq!(
        controller.opcodes(),
        &[WRITE_RAM.0, WRITE_RAM.0, LAUNCH_RAM.0]
    );
}

#[test]
fn a_refused_record_stops_the_download_at_that_record() {
    let mut controller = Recorder::new(Some(1));
    let mut link = Link::new(&mut controller);
    assert_eq!(
        patch::apply(&mut link, &IMAGE, &mut |_, _| {}),
        Err(Failure::Link(LinkError::Status {
            opcode: Opcode(WRITE_RAM.0),
            status: 0x0C,
        }))
    );
    assert_eq!(controller.opcodes(), &[WRITE_RAM.0, WRITE_RAM.0]);
}

#[test]
fn an_image_without_a_launch_record_sends_nothing() {
    let mut controller = Recorder::new(None);
    let mut link = Link::new(&mut controller);
    assert_eq!(
        patch::apply(&mut link, &IMAGE[..7], &mut |_, _| {}),
        Err(Failure::Image(Error::NoLaunch))
    );
    assert_eq!(controller.count, 0);
}
