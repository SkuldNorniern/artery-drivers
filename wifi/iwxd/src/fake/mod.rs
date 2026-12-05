mod boot;
mod commands;
mod memory;
mod registers;
mod station;

use crate::pcie::Error;
use crate::pcie::device::{Device, Outcome};
use crate::pcie::dma::{Chunk, Dma};
use crate::synthetic;
use std::collections::HashMap;
use std::vec::Vec;

pub use boot::Frame;
pub use commands::{Received, Transmitted};
use memory::Memory;

#[derive(Clone)]
pub struct Options {
    pub msix: bool,
    pub needs_prepare: bool,
    pub clock_stuck: bool,
    pub clock_lost: bool,
    pub bus_master_ignored: bool,
    pub alive_status: u16,
    pub never_alive: bool,
    pub sku: [u32; 3],
    pub sections: Vec<Vec<u8>>,
    pub loader: Vec<u8>,
    pub first_base: u64,
    pub allocation_limit: usize,
    pub silent_commands: bool,
    pub notify_before_response: Option<Frame>,
    pub wrong_revision: bool,
    pub fragmented: bool,
    pub pnvm: Vec<Vec<u8>>,
    pub start_in_d3: bool,
    pub memory_decode_off: bool,
    pub flood: u32,
    pub flood_blank: bool,
    pub station: bool,
    pub nvm_info: Vec<u8>,
    pub scan_status: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            msix: false,
            needs_prepare: false,
            clock_stuck: false,
            clock_lost: false,
            bus_master_ignored: false,
            alive_status: 0xcafe,
            never_alive: false,
            sku: [0x1111_0001, 0x2222_0002, 0x3333_0003],
            sections: Vec::new(),
            loader: Vec::new(),
            first_base: 0x2000_0000,
            allocation_limit: usize::MAX,
            silent_commands: false,
            notify_before_response: None,
            wrong_revision: false,
            fragmented: false,
            pnvm: Vec::new(),
            start_in_d3: false,
            memory_decode_off: false,
            flood: 0,
            flood_blank: false,
            station: false,
            nvm_info: Vec::new(),
            scan_status: 1,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Event {
    Gate,
    Fault,
    Clock,
    Alive,
    PnvmDone,
    Deliver(Vec<Frame>),
}

pub struct Fake {
    pub options: Options,
    pub violations: Vec<&'static str>,
    pub resets: u32,
    pub acknowledgements: u32,
    pub received: Vec<Received>,
    pub transmitted: Vec<Transmitted>,
    pub reports: Vec<(&'static [u8], &'static [u8])>,
    pub registers: Vec<(&'static [u8], u32)>,
    pub details: Vec<(&'static [u8], u32)>,
    pub pnvm: Option<Vec<u8>>,
    pub verified_sections: usize,
    pub verified_loader: bool,
    pub alive_delivered: bool,
    pub restocks: Vec<(bool, bool)>,
    kicked: bool,
    pub ivar: HashMap<u32, u8>,
    now: u64,
    config: [u8; 256],
    regs: HashMap<u32, u32>,
    prph: HashMap<u32, u32>,
    prph_address: u32,
    gate_open: bool,
    prepare_written: bool,
    clock_ready: bool,
    master_disabled: bool,
    booted: bool,
    held: bool,
    memory: Memory,
    events: Vec<(u64, Event)>,
    rx: boot::RxModel,
    tx: commands::TxModel,
    queues: HashMap<u32, commands::DataQueue>,
    flood_left: u32,
}

impl Options {
    pub fn synthetic() -> Self {
        Self {
            sections: synthetic::expected_sections(),
            loader: synthetic::LOADER.to_vec(),
            pnvm: synthetic::pnvm_chunks(),
            ..Self::default()
        }
    }
}

impl Fake {
    pub fn new(options: Options) -> Self {
        let mut config = [0u8; 256];
        config[0x00..0x04].copy_from_slice(&[0x86, 0x80, 0x25, 0x27]);
        config[0x06] = 0x10;
        config[0x34] = 0x40;
        config[0x40] = 0x05;
        config[0x41] = 0x50;
        config[0x50] = 0x01;
        config[0x51] = 0x70;
        config[0x54] = if options.start_in_d3 { 3 } else { 0 };
        config[0x70] = 0x11;
        if !options.memory_decode_off {
            config[0x04] |= 0x02;
        }
        let (msi_enable, msix_enable) = if options.msix { (0, 0x80) } else { (1, 0) };
        config[0x42] = msi_enable;
        config[0x73] = msix_enable;
        let gate_open = !options.needs_prepare;
        Self {
            memory: Memory::new(options.first_base, options.allocation_limit),
            flood_left: options.flood,
            options,
            violations: Vec::new(),
            resets: 0,
            acknowledgements: 0,
            received: Vec::new(),
            transmitted: Vec::new(),
            queues: HashMap::new(),
            reports: Vec::new(),
            registers: Vec::new(),
            details: Vec::new(),
            pnvm: None,
            verified_sections: 0,
            verified_loader: false,
            alive_delivered: false,
            restocks: Vec::new(),
            kicked: false,
            ivar: HashMap::new(),
            now: 0,
            config,
            regs: HashMap::new(),
            prph: HashMap::new(),
            prph_address: 0,
            gate_open,
            prepare_written: false,
            clock_ready: false,
            master_disabled: false,
            booted: false,
            held: false,
            events: Vec::new(),
            rx: boot::RxModel::default(),
            tx: commands::TxModel::default(),
        }
    }

    pub fn device_read_into(&self, address: u64, out: &mut [u8]) -> bool {
        match self.memory.device_read(address, out.len()) {
            Some(bytes) => {
                out.copy_from_slice(&bytes);
                true
            }
            None => false,
        }
    }

    pub fn register(&self, offset: u32) -> u32 {
        self.regs.get(&offset).copied().unwrap_or(0)
    }

    pub fn set_register(&mut self, offset: u32, value: u32) {
        self.regs.insert(offset, value);
    }

    pub fn push_notification(&mut self, frame: Frame) {
        self.schedule(100, Event::Deliver(vec![frame]));
    }

    pub fn push_batch(&mut self, frames: Vec<Frame>) {
        self.schedule(100, Event::Deliver(frames));
    }

    pub fn wait_for_event(&mut self) {
        let next = self.events.iter().map(|(at, _)| *at).min();
        if let Some(at) = next {
            self.advance_to(at);
        }
    }

    pub fn fault_after(&mut self, micros: u64) {
        self.schedule(micros, Event::Fault);
    }

    pub fn closed_buffers(&self) -> u32 {
        self.rx.closed
    }

    pub(crate) fn schedule(&mut self, after: u64, event: Event) {
        self.events.push((self.now + after, event));
    }

    pub fn function_level_reset(self) -> Self {
        Self::new(Options {
            start_in_d3: false,
            memory_decode_off: false,
            ..self.options
        })
    }

    fn in_d3(&self) -> bool {
        self.config[0x54] & 0x3 != 0
    }

    fn bus_master(&self) -> bool {
        !self.options.bus_master_ignored && self.config[0x04] & 0x04 != 0
    }

    fn advance_to(&mut self, target: u64) {
        while let Some(at) = self
            .events
            .iter()
            .map(|(at, _)| *at)
            .filter(|at| *at <= target)
            .min()
        {
            let index = self
                .events
                .iter()
                .position(|(time, _)| *time == at)
                .unwrap_or(0);
            let (_, event) = self.events.remove(index);
            self.now = self.now.max(at);
            self.fire(event);
        }
        self.now = self.now.max(target);
    }

    fn fire(&mut self, event: Event) {
        match event {
            Event::Gate => self.gate_open = true,
            Event::Fault => self.assert_error(),
            Event::Clock => self.clock_ready = true,
            Event::Alive => self.deliver_alive(),
            Event::PnvmDone => self.deliver_pnvm_done(),
            Event::Deliver(frames) => self.deliver(&frames, false),
        }
    }
}

impl Dma for Fake {
    fn allocate(&mut self, bytes: u32) -> Option<Chunk> {
        self.memory.allocate(bytes)
    }

    fn write(&mut self, chunk: u16, offset: u32, data: &[u8]) {
        self.memory.write(chunk, offset, data);
    }

    fn read(&mut self, chunk: u16, offset: u32, out: &mut [u8]) {
        self.memory.read(chunk, offset, out);
        if self.memory.address_of(chunk, offset) == self.rx.status {
            self.flood_step();
        }
    }
}

impl Device for Fake {
    fn read32(&mut self, offset: u32) -> u32 {
        if self.in_d3() || self.options.memory_decode_off {
            return u32::MAX;
        }
        self.register_read(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        if !self.in_d3() && !self.options.memory_decode_off {
            self.register_write(offset, value);
        }
    }

    fn write8(&mut self, offset: u32, value: u8) {
        self.ivar.insert(offset, value);
    }

    fn config_read(&mut self, offset: u16, width: u8) -> u32 {
        let at = usize::from(offset);
        (0..usize::from(width)).fold(0u32, |value, index| {
            value | u32::from(self.config[at + index]) << (8 * index)
        })
    }

    fn config_write(&mut self, offset: u16, width: u8, value: u32) {
        let at = usize::from(offset);
        for index in 0..usize::from(width) {
            self.config[at + index] = (value >> (8 * index)) as u8;
        }
    }

    fn delay_us(&mut self, micros: u32) -> Result<(), Error> {
        self.now_us().ok_or(Error::Clock)?;
        self.advance_to(self.now + u64::from(micros));
        Ok(())
    }

    fn now_us(&mut self) -> Option<u64> {
        (!self.options.clock_lost).then_some(self.now)
    }

    fn wait_interrupt(&mut self, micros: u32) -> bool {
        let deadline = self.now + u64::from(micros);
        loop {
            if !self.held && self.line() {
                self.held = true;
                return true;
            }
            let next = self
                .events
                .iter()
                .map(|(at, _)| *at)
                .filter(|at| *at <= deadline)
                .min();
            match next {
                Some(at) => self.advance_to(at),
                None => {
                    self.now = deadline;
                    return false;
                }
            }
        }
    }

    fn acknowledge_interrupt(&mut self) {
        self.acknowledgements += 1;
        self.held = false;
    }

    fn report(&mut self, step: &'static [u8], outcome: &'static [u8]) {
        self.reports.push((step, outcome));
    }

    fn report_timed(&mut self, step: &'static [u8], outcome: Outcome, _ms: u32) {
        self.reports.push((step, outcome.bytes()));
    }

    fn report_detail(&mut self, step: &'static [u8], outcome: &'static [u8], detail: u32) {
        self.reports.push((step, outcome));
        self.details.push((step, detail));
    }

    fn report_registers(
        &mut self,
        step: &'static [u8],
        outcome: &'static [u8],
        registers: &[(&'static [u8], u32)],
    ) {
        self.reports.push((step, outcome));
        self.registers.extend_from_slice(registers);
    }
}
