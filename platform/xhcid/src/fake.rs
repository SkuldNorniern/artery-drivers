//! A register model for host tests. Every window and the timer share one trace, so a test can
//! assert the order of accesses across windows.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use crate::mmio::{Clock, Registers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read { offset: u32, value: u32 },
    Write { offset: u32, value: u32 },
    Delay { microseconds: u32 },
}

pub type Trace = Rc<RefCell<Vec<Access>>>;

/// A register window. A read returns the next queued value for its offset when one is queued, so a
/// test can script a register that changes on its own, such as a reset bit that self-clears.
pub struct Window {
    regs: BTreeMap<u32, u32>,
    queued: BTreeMap<u32, VecDeque<u32>>,
    trace: Trace,
}

impl Window {
    pub fn new(trace: Trace) -> Self {
        Self {
            regs: BTreeMap::new(),
            queued: BTreeMap::new(),
            trace,
        }
    }

    pub fn set(&mut self, offset: u32, value: u32) {
        self.regs.insert(offset, value);
    }

    pub fn queue(&mut self, offset: u32, values: &[u32]) {
        self.queued
            .entry(offset)
            .or_default()
            .extend(values.iter().copied());
    }
}

impl Registers for Window {
    fn get(&mut self, offset: u32) -> Option<u32> {
        let value = match self.queued.get_mut(&offset).and_then(VecDeque::pop_front) {
            Some(value) => value,
            None => self.regs.get(&offset).copied().unwrap_or(0),
        };
        self.trace.borrow_mut().push(Access::Read { offset, value });
        Some(value)
    }

    fn put(&mut self, offset: u32, value: u32) -> bool {
        self.regs.insert(offset, value);
        self.trace
            .borrow_mut()
            .push(Access::Write { offset, value });
        true
    }
}

/// A clock that advances only by delays, so a bound on a wait is a bound on the delays it adds.
pub struct Timer {
    now_ns: u64,
    trace: Trace,
}

impl Timer {
    pub fn new(trace: Trace) -> Self {
        Self { now_ns: 0, trace }
    }
}

impl Clock for Timer {
    fn now_ns(&mut self) -> u64 {
        self.now_ns
    }

    fn delay_us(&mut self, microseconds: u32) {
        self.now_ns += u64::from(microseconds) * 1_000;
        self.trace.borrow_mut().push(Access::Delay { microseconds });
    }
}
