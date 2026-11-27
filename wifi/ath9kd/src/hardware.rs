use crate::transport::{Fault, Transport};
use usbgrant::bus::{Control, Pipe, Pipes, setup};
use usbgrant::interface::Interface;

const CONTROL_OUT_VENDOR_DEVICE: u8 = 0x40;
const BULK_OUT: u8 = 0x01;
const BULK_IN: u8 = 0x82;
const INTERRUPT_OUT: u8 = 0x04;
const INTERRUPT_IN: u8 = 0x83;
const TRANSFER_TIMEOUT_MS: u32 = 5_000;
const CONTROL_BYTES_MAX: usize = 64;
pub const BULK_BYTES: usize = 16_384;
const EVENT_BYTES: usize = 64;

pub struct Usb {
    interface: Interface,
}

impl Usb {
    pub const fn new(interface: Interface) -> Self {
        Self { interface }
    }

    pub fn interface(&mut self) -> &mut Interface {
        &mut self.interface
    }
}

impl Transport for Usb {
    fn control_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), Fault> {
        let mut copy = [0u8; CONTROL_BYTES_MAX];
        let bytes = copy.get_mut(..data.len()).ok_or(Fault::Stalled)?;
        bytes.copy_from_slice(data);
        let packet = setup(
            CONTROL_OUT_VENDOR_DEVICE,
            request,
            value,
            0,
            data.len() as u16,
        );
        self.interface.control(packet, bytes).map(drop)
    }

    fn interrupt_out(&mut self, frame: &[u8]) -> Result<(), Fault> {
        self.interface.send(Pipe::interrupt(INTERRUPT_OUT), frame)
    }

    fn interrupt_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.interface
            .receive(Pipe::interrupt(INTERRUPT_IN), out, TRANSFER_TIMEOUT_MS)
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<(), Fault> {
        self.interface.send(Pipe::bulk(BULK_OUT), data)
    }

    fn bulk_in(&mut self, deliver: &mut dyn FnMut(&[u8])) -> Result<bool, Fault> {
        let pipe = Pipe::bulk(BULK_IN);
        match self.interface.collect_with(pipe, deliver) {
            Some(done) => done.map(|_| true),
            None => {
                self.interface.submit_in(pipe, BULK_BYTES)?;
                Ok(false)
            }
        }
    }

    fn event_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        let pipe = Pipe::interrupt(INTERRUPT_IN);
        let limit = out.len().min(EVENT_BYTES);
        match self.interface.collect_in(pipe, &mut out[..limit]) {
            Some(done) => done,
            None => {
                self.interface.submit_in(pipe, EVENT_BYTES)?;
                Ok(0)
            }
        }
    }

    fn pause(&mut self, microseconds: u32) {
        self.interface.pause(microseconds);
    }
}
