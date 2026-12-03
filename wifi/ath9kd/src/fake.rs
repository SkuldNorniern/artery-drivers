use crate::transport::{Fault, Transport};
use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Write(u32, u32),
    Rmw(u32, u32, u32),
}

pub struct State {
    pub downloads: Vec<(u8, u16, Vec<u8>)>,
    pub sent: Vec<Vec<u8>>,
    pub bulk_sent: Vec<Vec<u8>>,
    pub bulk_inbox: VecDeque<Vec<u8>>,
    pub events: VecDeque<Vec<u8>>,
    pub registers: BTreeMap<u32, u32>,
    pub trace: Vec<Op>,
    pub clears: BTreeMap<u32, (u32, u32)>,
    pub ready: bool,
    pub connect_status: u8,
    pub connect_endpoint: u8,
    pub version: (u16, u16),
    pub chatter: bool,
    pub noise: bool,
    pub elapsed: u64,
    next_endpoint: u8,
    inbox: VecDeque<Vec<u8>>,
    wmi_endpoint: u8,
}

#[derive(Clone)]
pub struct Device(Rc<RefCell<State>>);

impl Default for Device {
    fn default() -> Self {
        Self::new()
    }
}

impl Device {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(State {
            downloads: Vec::new(),
            sent: Vec::new(),
            bulk_sent: Vec::new(),
            bulk_inbox: VecDeque::new(),
            events: VecDeque::new(),
            registers: BTreeMap::new(),
            trace: Vec::new(),
            clears: BTreeMap::new(),
            ready: true,
            connect_status: 0,
            connect_endpoint: 2,
            version: (1, 4),
            chatter: false,
            noise: false,
            elapsed: 0,
            next_endpoint: 3,
            inbox: VecDeque::new(),
            wmi_endpoint: 2,
        })))
    }

    pub fn state(&self) -> RefMut<'_, State> {
        self.0.borrow_mut()
    }
}

impl State {
    pub fn set_wmi_endpoint(&mut self, endpoint: u8) {
        self.wmi_endpoint = endpoint;
        self.connect_endpoint = endpoint;
    }

    fn frame(endpoint: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::from([endpoint, 0]);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        frame.extend_from_slice(&[0; 4]);
        frame.extend_from_slice(payload);
        frame
    }

    fn wmi_reply(&mut self, command: u16, sequence: u16, body: &[u8]) {
        let mut payload = Vec::new();
        payload.extend_from_slice(&command.to_be_bytes());
        payload.extend_from_slice(&sequence.to_be_bytes());
        payload.extend_from_slice(body);
        let endpoint = self.wmi_endpoint;
        self.inbox.push_back(Self::frame(endpoint, &payload));
    }

    fn answer_wmi(&mut self, payload: &[u8]) {
        let command = u16::from_be_bytes([payload[0], payload[1]]);
        let sequence = u16::from_be_bytes([payload[2], payload[3]]);
        let params = &payload[4..];
        if self.noise {
            self.wmi_reply(0x1001, 0, &[]);
        }
        if self.chatter {
            for _ in 0..32 {
                self.wmi_reply(0x1002, 0, &[]);
            }
            return;
        }
        match command {
            3 => {
                let (major, minor) = self.version;
                let mut body = major.to_be_bytes().to_vec();
                body.extend_from_slice(&minor.to_be_bytes());
                self.wmi_reply(command, sequence.wrapping_sub(1), &[0xFF; 4]);
                self.wmi_reply(command, sequence, &body);
            }
            20 => {
                let mut body = Vec::new();
                let (addresses, _) = params.as_chunks::<4>();
                for address in addresses {
                    let address = u32::from_be_bytes(*address);
                    let mut value = self.registers.get(&address).copied().unwrap_or(0);
                    if let Some((mask, reads)) = self.clears.get_mut(&address) {
                        if *reads == 0 {
                            value &= !*mask;
                            self.registers.insert(address, value);
                        } else {
                            *reads -= 1;
                        }
                    }
                    if (0x2000..0x2400).contains(&address) {
                        self.registers.insert(0x407C, value);
                    }
                    body.extend_from_slice(&value.to_be_bytes());
                }
                self.wmi_reply(command, sequence, &body);
            }
            21 => {
                let (pairs, _) = params.as_chunks::<8>();
                for pair in pairs {
                    let address = u32::from_be_bytes([pair[0], pair[1], pair[2], pair[3]]);
                    let value = u32::from_be_bytes([pair[4], pair[5], pair[6], pair[7]]);
                    self.registers.insert(address, value);
                    self.trace.push(Op::Write(address, value));
                }
                self.wmi_reply(command, sequence, &0u32.to_be_bytes());
            }
            32 => {
                let address = u32::from_be_bytes([params[0], params[1], params[2], params[3]]);
                let set = u32::from_be_bytes([params[4], params[5], params[6], params[7]]);
                let clear = u32::from_be_bytes([params[8], params[9], params[10], params[11]]);
                let old = self.registers.get(&address).copied().unwrap_or(0);
                self.registers.insert(address, (old & !clear) | set);
                self.trace.push(Op::Rmw(address, set, clear));
                self.wmi_reply(command, sequence, &0u32.to_be_bytes());
            }
            _ => self.wmi_reply(command, sequence, &0u32.to_be_bytes()),
        }
    }
}

impl Transport for Device {
    fn control_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), Fault> {
        self.state().control_out(request, value, data)
    }

    fn interrupt_out(&mut self, frame: &[u8]) -> Result<(), Fault> {
        self.state().interrupt_out(frame)
    }

    fn interrupt_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.state().interrupt_in(out)
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<(), Fault> {
        self.state().bulk_sent.push(data.to_vec());
        Ok(())
    }

    fn bulk_in(&mut self, deliver: &mut dyn FnMut(&[u8])) -> Result<bool, Fault> {
        let chunk = self.state().bulk_inbox.pop_front();
        match chunk {
            Some(chunk) => {
                deliver(&chunk);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn event_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        let mut state = self.state();
        let Some(chunk) = state.events.pop_front() else {
            return Ok(0);
        };
        out[..chunk.len()].copy_from_slice(&chunk);
        Ok(chunk.len())
    }

    fn pause(&mut self, microseconds: u32) {
        self.state().elapsed += u64::from(microseconds);
    }
}

impl State {
    fn control_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), Fault> {
        self.downloads.push((request, value, data.to_vec()));
        if request == 0x31 && self.ready {
            let mut payload = Vec::from([0, 1]);
            payload.extend_from_slice(&[0, 33, 0, 128, 8, 0]);
            self.inbox.push_back(Self::frame(0, &payload));
        }
        Ok(())
    }

    fn interrupt_out(&mut self, frame: &[u8]) -> Result<(), Fault> {
        self.sent.push(frame.to_vec());
        let endpoint = frame[0];
        let payload = &frame[8..];
        if endpoint == 0 {
            if payload[..2] == [0, 2] {
                let service = [payload[2], payload[3]];
                let mut reply = Vec::from([0, 3]);
                reply.extend_from_slice(&service);
                let service = u16::from_be_bytes(service);
                let endpoint = if service == 0x0100 {
                    self.connect_endpoint
                } else {
                    if self.next_endpoint == self.wmi_endpoint {
                        self.next_endpoint += 1;
                    }
                    let next = self.next_endpoint;
                    self.next_endpoint += 1;
                    next
                };
                reply.extend_from_slice(&[self.connect_status, endpoint, 1, 0, 0, 0]);
                self.inbox.push_back(Self::frame(0, &reply));
            }
        } else if endpoint == self.wmi_endpoint {
            self.answer_wmi(payload);
        }
        Ok(())
    }

    fn interrupt_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        let frame = self.inbox.pop_front().ok_or(Fault::Timeout)?;
        out[..frame.len()].copy_from_slice(&frame);
        Ok(frame.len())
    }
}
