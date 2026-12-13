use crate::register as reg;
use crate::timing::Timing;

/// The longest a transaction may wait for its completion event before the controller is reset.
const WAIT_NS: u64 = 100_000_000;

/// Register access to one controller window. A failed access returns `None` or `false`, which the
/// master turns into `Error::Register`.
pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A transfer is longer than the FIFO holds, or empty.
    Length,
    Register,
    /// The slave did not acknowledge its address or a data byte.
    Nack,
    ArbLost,
    /// The completion event did not arrive within the wait.
    Timeout,
}

/// One I2C host controller, programmed for one bus speed. The master keeps no state of its own
/// beyond the controller it drives, so two masters over two windows never share anything.
pub struct Master<R, C> {
    regs: R,
    clock: C,
    timing: Timing,
}

impl<R: Registers, C: FnMut() -> u64> Master<R, C> {
    pub fn new(regs: R, clock: C, timing: Timing) -> Self {
        Self {
            regs,
            clock,
            timing,
        }
    }

    /// Brings the controller to its idle state with the bus timing applied. The transfers below
    /// assume this has run.
    pub fn start(&mut self) -> Result<(), Error> {
        self.put(reg::START, 0)?;
        let stale = self.get(reg::INTR_STAT)?;
        self.put(reg::INTR_STAT, stale)?;
        self.put(reg::SOFTRESET, reg::SOFT_RST)?;
        self.put(reg::IO_CONFIG, reg::IO_CONFIG_OPEN_DRAIN)?;
        self.put(reg::CLOCK_DIV, self.timing.clock_div)?;
        self.put(reg::TIMING, self.timing.timing)?;
        self.put(reg::EXT_CONF, self.timing.ext_conf)?;
        self.put(
            reg::CONTROL,
            reg::CONTROL_ACKERR_DET_EN | reg::CONTROL_CLK_EXT_EN,
        )?;
        self.put(reg::DELAY_LEN, reg::DELAY_LEN_VALUE)
    }

    /// Writes `bytes` to the slave at `address` as one transaction, ending in a stop.
    pub fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), Error> {
        self.transact(address, bytes, &mut [])
    }

    /// Reads `out.len()` bytes from the slave at `address` as one transaction.
    pub fn read(&mut self, address: u8, out: &mut [u8]) -> Result<(), Error> {
        self.transact(address, &[], out)
    }

    /// Writes `bytes`, then reads `out` after a repeated start, so the slave answers the read at
    /// the position the write set.
    pub fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), Error> {
        self.transact(address, bytes, out)
    }

    fn transact(&mut self, address: u8, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
        let total = tx.len() + rx.len();
        if total == 0 || tx.len() > reg::FIFO_DEPTH || rx.len() > reg::FIFO_DEPTH {
            return Err(Error::Length);
        }
        self.put(reg::FIFO_ADDR_CLR, reg::FIFO_ADDR_CLR_BIT)?;
        let stale = self.get(reg::INTR_STAT)?;
        self.put(reg::INTR_STAT, stale)?;
        self.put(reg::INTR_MASK, reg::EVENTS)?;
        match (tx.is_empty(), rx.is_empty()) {
            (false, true) => {
                self.put(reg::SLAVE_ADDR, u32::from(address) << 1)?;
                self.put(reg::TRANSFER_LEN, tx.len() as u32)?;
                self.put(reg::TRANSAC_LEN, 1)?;
                self.set_control(0)?;
            }
            (true, false) => {
                self.put(reg::SLAVE_ADDR, (u32::from(address) << 1) | 1)?;
                self.put(reg::TRANSFER_LEN, rx.len() as u32)?;
                self.put(reg::TRANSAC_LEN, 1)?;
                self.set_control(0)?;
            }
            _ => {
                self.put(reg::SLAVE_ADDR, u32::from(address) << 1)?;
                self.put(reg::TRANSFER_LEN, tx.len() as u32 | (rx.len() as u32) << 8)?;
                self.put(reg::TRANSAC_LEN, 2)?;
                self.set_control(reg::CONTROL_DIR_CHANGE | reg::CONTROL_RS)?;
            }
        }
        for &byte in tx {
            self.put(reg::DATA_PORT, u32::from(byte))?;
        }
        self.put(reg::START, reg::TRANSAC_START)?;
        self.wait_complete()?;
        for slot in rx.iter_mut() {
            *slot = self.get(reg::DATA_PORT)? as u8;
        }
        Ok(())
    }

    /// Replaces the direction and repeated-start bits of the control register, keeping the bits
    /// `start` set.
    fn set_control(&mut self, extra: u32) -> Result<(), Error> {
        let base = reg::CONTROL_ACKERR_DET_EN | reg::CONTROL_CLK_EXT_EN;
        self.put(reg::CONTROL, base | extra)
    }

    /// Waits for the completion event. An error event ends the transaction, and the controller is
    /// restarted so the next transaction starts from the idle state.
    fn wait_complete(&mut self) -> Result<(), Error> {
        let deadline = (self.clock)().saturating_add(WAIT_NS);
        loop {
            let expired = (self.clock)() >= deadline;
            let status = self.get(reg::INTR_STAT)? & reg::EVENTS;
            if status != 0 {
                self.put(reg::INTR_STAT, status)?;
            }
            let outcome = if status & reg::ARB_LOST != 0 {
                Some(Error::ArbLost)
            } else if status & (reg::ACKERR | reg::HS_NACKERR) != 0 {
                Some(Error::Nack)
            } else if status & reg::TRANSAC_COMP != 0 {
                None
            } else if expired {
                Some(Error::Timeout)
            } else {
                continue;
            };
            self.put(reg::INTR_MASK, 0)?;
            return match outcome {
                None => Ok(()),
                Some(error) => self.start().and(Err(error)),
            };
        }
    }

    fn get(&mut self, offset: u32) -> Result<u32, Error> {
        self.regs.get(offset).ok_or(Error::Register)
    }

    fn put(&mut self, offset: u32, value: u32) -> Result<(), Error> {
        self.regs
            .put(offset, value)
            .then_some(())
            .ok_or(Error::Register)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing;
    use std::collections::VecDeque;
    use std::mem;

    const DEVICE: u8 = 0x55;

    /// A controller with one slave at `DEVICE`. The slave holds 256 registers and takes the first
    /// byte of a write as the register pointer. Writes to `DATA_PORT` fill the transmit FIFO, and a
    /// `START` runs the transaction against the slave.
    struct Fake {
        slave: u32,
        tx: Vec<u8>,
        rx: VecDeque<u8>,
        intr: u32,
        transfer_len: u32,
        memory: [u8; 256],
        pointer: u8,
        writes: Vec<(u32, u32)>,
        acks: bool,
        completes: bool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                slave: 0,
                tx: Vec::new(),
                rx: VecDeque::new(),
                intr: 0,
                transfer_len: 0,
                memory: [0; 256],
                pointer: 0,
                writes: Vec::new(),
                acks: true,
                completes: true,
            }
        }

        fn run(&mut self) {
            if !self.completes {
                return;
            }
            if self.slave >> 1 != u32::from(DEVICE) || !self.acks {
                self.intr |= reg::ACKERR;
                return;
            }
            let tx_len = (self.transfer_len & 0xff) as usize;
            let rx_len = (self.transfer_len >> 8) as usize;
            let payload = mem::take(&mut self.tx);
            if self.slave & 1 == 0 && !payload.is_empty() {
                self.pointer = payload[0];
                for (offset, byte) in payload[1..tx_len.min(payload.len())].iter().enumerate() {
                    self.memory[usize::from(self.pointer).wrapping_add(offset) % 256] = *byte;
                }
            }
            let read_len = if self.slave & 1 == 1 { tx_len } else { rx_len };
            for offset in 0..read_len {
                let index = usize::from(self.pointer).wrapping_add(offset) % 256;
                self.rx.push_back(self.memory[index]);
            }
            self.intr |= reg::TRANSAC_COMP;
        }
    }

    impl Registers for Fake {
        fn get(&mut self, offset: u32) -> Option<u32> {
            Some(match offset {
                reg::INTR_STAT => self.intr,
                reg::DATA_PORT => u32::from(self.rx.pop_front().unwrap_or(0)),
                _ => 0,
            })
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            self.writes.push((offset, value));
            match offset {
                reg::DATA_PORT => self.tx.push(value as u8),
                reg::INTR_STAT => self.intr &= !value,
                reg::SLAVE_ADDR => self.slave = value,
                reg::TRANSFER_LEN => self.transfer_len = value,
                reg::START if value & reg::TRANSAC_START != 0 => self.run(),
                _ => {}
            }
            true
        }
    }

    fn master(fake: Fake) -> Master<Fake, impl FnMut() -> u64> {
        let mut ticks = 0;
        let clock = move || {
            ticks += 1_000_000;
            ticks
        };
        let timing = timing::for_speed(26_000_000, 400_000).expect("timing");
        Master::new(fake, clock, timing)
    }

    #[test]
    fn a_write_lands_in_the_slave_register_map() {
        let mut m = master(Fake::new());
        m.start().expect("start");
        m.write(DEVICE, &[0x20, 0xab, 0xcd]).expect("write");
        assert_eq!(m.regs.memory[0x20], 0xab);
        assert_eq!(m.regs.memory[0x21], 0xcd);
    }

    #[test]
    fn a_write_read_returns_what_the_slave_holds_at_the_pointer() {
        let mut fake = Fake::new();
        fake.memory[0x40] = 0x5a;
        fake.memory[0x41] = 0xa5;
        let mut m = master(fake);
        m.start().expect("start");
        let mut out = [0u8; 2];
        m.write_read(DEVICE, &[0x40], &mut out).expect("write_read");
        assert_eq!(out, [0x5a, 0xa5]);
    }

    #[test]
    fn a_transfer_longer_than_the_fifo_is_refused_before_the_bus_is_touched() {
        let mut m = master(Fake::new());
        m.start().expect("start");
        let before = m.regs.writes.len();
        let long = [0u8; reg::FIFO_DEPTH + 1];
        assert_eq!(m.write(DEVICE, &long), Err(Error::Length));
        assert_eq!(m.regs.writes.len(), before);
    }

    #[test]
    fn an_absent_slave_reports_nack_and_restarts_the_controller() {
        let mut fake = Fake::new();
        fake.acks = false;
        let mut m = master(fake);
        m.start().expect("start");
        let before = m.regs.writes.len();
        assert_eq!(m.write(DEVICE, &[0x01]), Err(Error::Nack));
        assert!(
            m.regs.writes[before..]
                .iter()
                .any(|&(o, _)| o == reg::SOFTRESET)
        );
    }

    #[test]
    fn a_controller_that_never_completes_times_out() {
        let mut fake = Fake::new();
        fake.completes = false;
        let mut m = master(fake);
        m.start().expect("start");
        assert_eq!(m.write(DEVICE, &[0x01]), Err(Error::Timeout));
    }
}
