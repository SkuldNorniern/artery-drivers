use crate::pcie::Error;
use crate::pcie::device::{Device, Outcome};
use crate::pcie::dma::{Chunk, Dma};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent,
    WaitRegistration,
};
use artery_program::dma::{Dma as Mapping, dma, set_dma_budget};
use artery_program::line::{Line, Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit};
use core::hint::spin_loop;
use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

const BAR: u64 = 0;
const BAR_BYTES: u32 = 0x4000;
const CHUNKS: usize = 64;
const SPIN_LIMIT_US: u32 = 1000;
pub const INTERRUPT_KEY: u64 = 1;

pub struct Ax210 {
    kernel: Kernel,
    console: CapabilityHandle,
    function: CapabilityHandle,
    interrupt: CapabilityHandle,
    wait: CapabilityHandle,
    sleeper: CapabilityHandle,
    bar: *mut u8,
    chunks: [Option<(Mapping, u32)>; CHUNKS],
    count: usize,
}

pub fn line(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], outcome: &[u8]) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"iwxd: step="),
            Part::Text(step),
            Part::Text(b" outcome="),
            Part::Text(outcome),
            Part::Text(b"\n"),
        ],
    );
}

fn refused<T>(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    step: &[u8],
    reason: &[u8],
) -> Option<T> {
    line(kernel, console, step, reason);
    None
}

impl Ax210 {
    pub fn open(
        mut kernel: Kernel,
        function: CapabilityHandle,
        console: CapabilityHandle,
    ) -> Option<Self> {
        let mut region = CapabilityHandle::empty();
        let mut base = 0u64;
        if kernel.pci_bar_region(&function, BAR, &mut region).status != 0 {
            return refused(&mut kernel, console, b"bar", b"region refused");
        }
        if kernel.region_map(&region, &mut base).status != 0 {
            return refused(&mut kernel, console, b"bar", b"map refused");
        }
        line(&mut kernel, console, b"bar", b"ok");
        let mut interrupt = CapabilityHandle::empty();
        let mut wait = CapabilityHandle::empty();
        let mut sleeper = CapabilityHandle::empty();
        if kernel.pci_interrupt(&function, &mut interrupt).status != 0
            || kernel.wait_create(&mut wait).status != 0
            || kernel.wait_create(&mut sleeper).status != 0
        {
            return refused(&mut kernel, console, b"interrupt", b"object refused");
        }
        let registration = WaitRegistration {
            wait,
            subject: interrupt,
            key: INTERRUPT_KEY,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_INTERRUPT,
        };
        if kernel.wait_register(&registration).status != 0 {
            return refused(&mut kernel, console, b"interrupt", b"registration refused");
        }
        line(&mut kernel, console, b"interrupt", b"ok");
        Some(Self {
            kernel,
            console,
            function,
            interrupt,
            wait,
            sleeper,
            bar: base as *mut u8,
            chunks: [const { None }; CHUNKS],
            count: 0,
        })
    }

    pub fn watch(&mut self, subject: CapabilityHandle, key: u64, source: u32) -> bool {
        let registration = WaitRegistration {
            wait: self.wait,
            subject,
            key,
            trigger: WAIT_TRIGGER_LEVEL,
            source,
        };
        self.kernel.wait_register(&registration).status == 0
    }

    pub fn wait_events(&mut self, events: &mut [WaitEvent], timeout_ms: i64) -> bool {
        self.kernel.wait(&self.wait, events, timeout_ms).status == 0
    }

    fn mapping(&self, chunk: u16, offset: u32, length: usize) -> Option<*mut u8> {
        let (mapping, bytes) = self.chunks.get(usize::from(chunk))?.as_ref()?;
        let end = (offset as usize).checked_add(length)?;
        if end > *bytes as usize {
            return None;
        }
        // SAFETY: `virtual_base` maps `bytes` bytes and `offset + length` was checked against it.
        Some(unsafe { mapping.virtual_base.add(offset as usize) })
    }
}

impl Device for Ax210 {
    fn report(&mut self, step: &'static [u8], outcome: &'static [u8]) {
        line(&mut self.kernel, self.console, step, outcome);
    }

    fn report_timed(&mut self, step: &'static [u8], outcome: Outcome, ms: u32) {
        write(
            &mut self.kernel,
            self.console,
            &[
                Part::Text(b"iwxd: step="),
                Part::Text(step),
                Part::Text(b" outcome="),
                Part::Text(outcome.bytes()),
                Part::Text(b" ms="),
                Part::Number(ms),
                Part::Text(b"\n"),
            ],
        );
    }

    fn report_registers(
        &mut self,
        step: &'static [u8],
        outcome: &'static [u8],
        registers: &[(&'static [u8], u32)],
    ) {
        let mut line = Line::new();
        line.text(b"iwxd: step=").text(step);
        line.text(b" outcome=").text(outcome);
        for (name, value) in registers {
            line.text(b" ").text(name).text(b"=0x");
            line.hex4((value >> 16) as u16).hex4(*value as u16);
        }
        line.text(b"\n");
        line.write(&mut self.kernel, self.console);
    }

    fn report_detail(&mut self, step: &'static [u8], outcome: &'static [u8], detail: u32) {
        write(
            &mut self.kernel,
            self.console,
            &[
                Part::Text(b"iwxd: step="),
                Part::Text(step),
                Part::Text(b" outcome="),
                Part::Text(outcome),
                Part::Text(b" detail="),
                Part::Number(detail),
                Part::Text(b"\n"),
            ],
        );
    }

    fn read32(&mut self, offset: u32) -> u32 {
        if offset + 4 > BAR_BYTES {
            return u32::MAX;
        }
        // SAFETY: `bar` maps BAR0 and `offset + 4` was checked against its size.
        unsafe { read_volatile(self.bar.add(offset as usize).cast::<u32>()) }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        if offset + 4 <= BAR_BYTES {
            // SAFETY: as `read32`.
            unsafe { write_volatile(self.bar.add(offset as usize).cast::<u32>(), value) };
        }
    }

    fn write8(&mut self, offset: u32, value: u8) {
        if offset < BAR_BYTES {
            // SAFETY: as `read32`.
            unsafe { write_volatile(self.bar.add(offset as usize), value) };
        }
    }

    fn config_read(&mut self, offset: u16, width: u8) -> u32 {
        let reply =
            self.kernel
                .pci_config_read(&self.function, u64::from(offset), u64::from(width));
        if reply.status == 0 {
            reply.result as u32
        } else {
            u32::MAX
        }
    }

    fn config_write(&mut self, offset: u16, width: u8, value: u32) {
        let _ = self.kernel.pci_config_write(
            &self.function,
            u64::from(offset),
            u64::from(width),
            u64::from(value),
        );
    }

    fn delay_us(&mut self, micros: u32) -> Result<(), Error> {
        let start = self.now_us().ok_or(Error::Clock)?;
        if micros >= SPIN_LIMIT_US {
            let mut events = [WaitEvent::empty(); 1];
            let _ = self
                .kernel
                .wait(&self.sleeper, &mut events, i64::from(micros.div_ceil(1000)));
        }
        while self.now_us().ok_or(Error::Clock)?.saturating_sub(start) < u64::from(micros) {
            spin_loop();
        }
        Ok(())
    }

    fn now_us(&mut self) -> Option<u64> {
        monotonic_ns().map(|nanos| nanos / 1000)
    }

    fn wait_interrupt(&mut self, micros: u32) -> bool {
        let mut events = [WaitEvent::empty(); 2];
        let reply = self
            .kernel
            .wait(&self.wait, &mut events, i64::from(micros.div_ceil(1000)));
        reply.status == 0
            && events
                .iter()
                .any(|event| event.key == INTERRUPT_KEY && event.status == WAIT_STATUS_READY)
    }

    fn acknowledge_interrupt(&mut self) {
        if self.kernel.interrupt_function_gone(&self.interrupt) {
            exit(&mut self.kernel, 0);
        }
    }
}

impl Dma for Ax210 {
    fn allocate(&mut self, bytes: u32) -> Option<Chunk> {
        if self.count == CHUNKS {
            return None;
        }
        let total = self
            .chunks
            .iter()
            .flatten()
            .map(|(_, held)| *held as usize)
            .sum::<usize>()
            + bytes as usize;
        if !set_dma_budget(&mut self.kernel, &self.function, 0, total) {
            return None;
        }
        let mapping = dma(&mut self.kernel, &self.function, 0, bytes as usize)?;
        let device = mapping.device;
        self.chunks[self.count] = Some((mapping, bytes));
        self.count += 1;
        Some(Chunk {
            id: (self.count - 1) as u16,
            device,
            bytes,
        })
    }

    fn write(&mut self, chunk: u16, offset: u32, data: &[u8]) {
        if let Some(target) = self.mapping(chunk, offset, data.len()) {
            // SAFETY: `target` is valid for `data.len()` bytes and the pool memory does not
            // overlap a caller slice.
            unsafe { copy_nonoverlapping(data.as_ptr(), target, data.len()) };
            fence(Ordering::SeqCst);
        }
    }

    fn read(&mut self, chunk: u16, offset: u32, out: &mut [u8]) {
        fence(Ordering::SeqCst);
        if let Some(source) = self.mapping(chunk, offset, out.len()) {
            // SAFETY: `source` is valid for `out.len()` bytes and does not overlap `out`.
            unsafe { copy_nonoverlapping(source, out.as_mut_ptr(), out.len()) };
        }
    }
}
