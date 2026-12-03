use crate::dma::EVENT_COMMAND_DONE;
use std::collections::{HashMap, VecDeque};
use usbgrant::bus::{Control, Fault, Pipe, Pipes};

pub const COMMAND: u8 = 0x08;
pub const RESPONSE: u8 = 0x85;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Control([u8; 8]),
    Command(u8, Vec<u8>),
}

#[derive(Default)]
pub struct Scripted {
    pub registers: HashMap<u16, u32>,
    pub events: Vec<Event>,
    pub responses: VecDeque<Vec<u8>>,
    pub silent_mcu: bool,
    pub failing_controls: u32,
    pub slept_us: u32,
}

impl Scripted {
    pub fn commands(&self, command: u8) -> Vec<&[u8]> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Command(seen, payload) if *seen == command => Some(payload.as_slice()),
                _ => None,
            })
            .collect()
    }

    pub fn controls(&self) -> Vec<[u8; 8]> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Control(setup) => Some(*setup),
                Event::Command(..) => None,
            })
            .collect()
    }
}

impl Control for Scripted {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        self.events.push(Event::Control(setup));
        if self.failing_controls > 0 {
            self.failing_controls -= 1;
            return Err(Fault::Stalled);
        }
        if setup[1] == 7 {
            let index = u16::from_le_bytes([setup[4], setup[5]]);
            let word = self.registers.get(&index).copied().unwrap_or(0);
            data[..4].copy_from_slice(&word.to_le_bytes());
            return Ok(4);
        }
        Ok(data.len())
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, microseconds: u32) {
        self.slept_us += microseconds;
    }
}

impl Pipes for Scripted {
    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault> {
        let info = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let length = (info & 0xffff) as usize;
        let sequence = ((info >> 16) & 0xf) as u8;
        let command = ((info >> 20) & 0x7f) as u8;
        assert_eq!(pipe.address, COMMAND);
        self.events
            .push(Event::Command(command, data[4..4 + length].to_vec()));
        if !self.silent_mcu && sequence != 0 {
            let word = (u32::from(sequence) << 16) | (EVENT_COMMAND_DONE << 20);
            self.responses.push_back(word.to_le_bytes().to_vec());
        }
        Ok(())
    }

    fn submit_in(&mut self, _: Pipe, _: usize) -> Result<(), Fault> {
        Ok(())
    }

    fn collect_with(
        &mut self,
        pipe: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>> {
        assert_eq!(pipe.address, RESPONSE);
        let packet = self.responses.pop_front()?;
        deliver(&packet);
        Some(Ok(packet.len()))
    }
}
