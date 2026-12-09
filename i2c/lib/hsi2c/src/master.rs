use crate::register as reg;

/// The longest a transfer may take before the controller is given up, the vendor's per transfer
/// timeout (EXYNOS5_I2C_TIMEOUT, 1000 ms).
const WAIT_NS: u64 = 1_000_000_000;
const FIFO_TRIGGER_MAX: usize = 8;

pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Length,
    Register,
    Clock,
    /// No slave answered the address byte: the slave is absent or not powered.
    AddressNoAck,
    /// A slave answered the address and then refused a data byte.
    DataNoAck,
    Aborted,
    Timeout,
}

/// How the vendor drives a bus, from the flags on its device-tree node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusPolicy {
    /// `samsung,reset-before-trans`: the controller is reset and reprogrammed before every message.
    pub reset_before_message: bool,
    /// `samsung,stop-after-trans`: every message ends with a stop, never a repeated start.
    pub stop_after_message: bool,
}

pub struct Master<R, C> {
    regs: R,
    clock: C,
    policy: BusPolicy,
}

impl<R: Registers, C: FnMut() -> u64> Master<R, C> {
    pub fn new(regs: R, clock: C, policy: BusPolicy) -> Self {
        Self {
            regs,
            clock,
            policy,
        }
    }

    /// Brings the controller out of reset the way the vendor probe does: the USI block is released
    /// first, then the controller is reset, then it is set to master.
    pub fn start(&mut self) -> Result<(), Error> {
        self.put(reg::USI_CON, 0)?;
        self.put(reg::CTL, reg::SW_RST)?;
        self.put(reg::CTL, 0)?;
        self.put(reg::CTL, reg::FUNC_MODE_I2C | reg::MASTER)?;
        if self.get(reg::CTL)? & reg::MASTER == 0 {
            return Err(Error::Clock);
        }
        self.put(reg::CONF, reg::AUTO_MODE)?;
        self.put(reg::TRAILIG_CTL, reg::TRAILING_COUNT)?;
        self.put(reg::TIMING_FS1, reg::FS_TIMING[0])?;
        self.put(reg::TIMING_FS2, reg::FS_TIMING[1])?;
        self.put(reg::TIMING_FS3, reg::FS_TIMING[2])?;
        let timeout = self.get(reg::TIMEOUT)?;
        self.put(reg::TIMEOUT, timeout & !reg::TIMEOUT_EN)
    }

    pub fn send(&mut self, address: u8, bytes: &[u8], stop: bool) -> Result<(), Error> {
        if bytes.len() > reg::FIFO_DEPTH {
            return Err(Error::Length);
        }
        self.prepare()?;
        self.select(address, reg::TXCHON, bytes.len())?;
        for &byte in bytes {
            self.put(reg::TX_DATA, u32::from(byte))?;
        }
        self.launch(0, bytes.len(), stop)?;
        self.finish()
    }

    /// Receives `out.len()` bytes and returns the most bytes the RX FIFO held at one poll, so a
    /// caller can tell an empty FIFO from bytes that arrived and were read.
    pub fn receive(&mut self, address: u8, out: &mut [u8], stop: bool) -> Result<u32, Error> {
        if out.len() > reg::FIFO_DEPTH {
            return Err(Error::Length);
        }
        self.prepare()?;
        self.select(address, reg::RXCHON, out.len())?;
        self.launch(reg::READ_WRITE, out.len(), stop)?;
        let deadline = (self.clock)().saturating_add(WAIT_NS);
        let mut filled = 0;
        let mut peak = 0;
        let mut done = false;
        loop {
            let expired = (self.clock)() >= deadline;
            done |= self.events()? & reg::TRANS_DONE != 0;
            let level =
                (self.get(reg::FIFO_STATUS)? & reg::RX_FIFO_LEVEL_MASK) >> reg::RX_FIFO_LEVEL_SHIFT;
            peak = peak.max(level);
            for _ in 0..level.min((out.len() - filled) as u32) {
                out[filled] = self.get(reg::RX_DATA)? as u8;
                filled += 1;
            }
            if filled == out.len() && done {
                return Ok(peak);
            }
            if done && filled < out.len() && level == 0 {
                return Err(Error::Aborted);
            }
            if expired {
                return Err(Error::Timeout);
            }
        }
    }

    fn prepare(&mut self) -> Result<(), Error> {
        if self.policy.reset_before_message {
            self.start()?;
        }
        Ok(())
    }

    /// Enables both FIFOs with their trigger levels set to the message length, capped at the
    /// vendor's trigger criterion, as the vendor driver does for every transfer.
    fn select(&mut self, address: u8, channel: u32, len: usize) -> Result<(), Error> {
        let trigger = len.min(FIFO_TRIGGER_MAX) as u32;
        let fifo = reg::RXFIFO_EN
            | reg::TXFIFO_EN
            | (trigger << reg::RXFIFO_TRIGGER_SHIFT)
            | (trigger << reg::TXFIFO_TRIGGER_SHIFT);
        self.put(reg::FIFO_CTL, fifo)?;
        self.put(reg::INT_ENABLE, reg::TRANSFER_EVENTS)?;
        let stale = self.get(reg::INT_STATUS)?;
        self.put(reg::INT_STATUS, stale)?;
        self.put(reg::ADDR, u32::from(address) << reg::ADDR_SHIFT)?;
        self.put(reg::CTL, reg::FUNC_MODE_I2C | reg::MASTER | channel)
    }

    /// The low half of AUTO_CONF is the byte count of the transfer. The controller starts only
    /// when MASTER_RUN is set, so the count is written first and the run bit second.
    fn launch(&mut self, direction: u32, len: usize, stop: bool) -> Result<(), Error> {
        let mut value = direction | (len as u32 & reg::AUTO_LEN_MASK);
        if stop || self.policy.stop_after_message {
            value |= reg::STOP_AFTER_TRANS;
        }
        self.put(reg::AUTO_CONF, value)?;
        self.put(reg::AUTO_CONF, value | reg::MASTER_RUN)
    }

    /// The expiry is sampled before the status is read. A transfer that completes after the
    /// deadline passed is seen by the read that follows, so it is never reported as a timeout
    /// that it was not.
    fn finish(&mut self) -> Result<(), Error> {
        let deadline = (self.clock)().saturating_add(WAIT_NS);
        loop {
            let expired = (self.clock)() >= deadline;
            if self.events()? & reg::TRANS_DONE != 0 {
                return Ok(());
            }
            if expired {
                return Err(Error::Timeout);
            }
        }
    }

    /// Takes the latched transfer events and acknowledges them, so each event is seen once.
    fn events(&mut self) -> Result<u32, Error> {
        let status = self.get(reg::INT_STATUS)? & reg::TRANSFER_EVENTS;
        if status != 0 {
            self.put(reg::INT_STATUS, status)?;
        }
        if status & reg::NO_DEV != 0 {
            return Err(Error::AddressNoAck);
        }
        if status & reg::NO_DEV_ACK != 0 {
            return Err(Error::DataNoAck);
        }
        if status & (reg::TRANS_ABORT | reg::BUS_TIMEOUT) != 0 {
            return Err(Error::Aborted);
        }
        Ok(status)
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
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::vec::Vec;

    const SLOTS: usize = 0x80 / 4;

    #[derive(Default)]
    struct Device {
        registers: [u32; SLOTS],
        writes: usize,
        master_stuck_low: bool,
        usi_con: u32,
        nacks: bool,
        absent: bool,
        sent: Vec<u8>,
        pending: VecDeque<u8>,
        auto_conf: Vec<u32>,
        /// When set, the transfer completes only once the clock has been read this many times,
        /// so the test controls exactly when the done event lands.
        late_done: Option<(Rc<Cell<u32>>, u32)>,
    }

    impl Registers for &mut Device {
        fn get(&mut self, offset: u32) -> Option<u32> {
            let index = usize::try_from(offset / 4).ok()?;
            let value = match offset {
                reg::FIFO_STATUS => (self.pending.len() as u32) << reg::RX_FIFO_LEVEL_SHIFT,
                reg::RX_DATA => u32::from(self.pending.pop_front()?),
                reg::INT_STATUS => {
                    let mut value = *self.registers.get(index)?;
                    if let Some((clock_reads, after)) = &self.late_done
                        && clock_reads.get() >= *after
                    {
                        value |= reg::TRANS_DONE;
                    }
                    value
                }
                _ => *self.registers.get(index)?,
            };
            Some(value)
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            self.writes += 1;
            let Ok(index) = usize::try_from(offset / 4) else {
                return false;
            };
            match offset {
                reg::CTL if self.master_stuck_low => return true,
                reg::USI_CON => self.usi_con = value,
                reg::TX_DATA => self.sent.push(value as u8),
                reg::INT_STATUS => {
                    self.registers[index] &= !value;
                    return true;
                }
                reg::AUTO_CONF if value & reg::MASTER_RUN != 0 => {
                    self.auto_conf.push(value);
                    if self.late_done.is_some() {
                        return true;
                    }
                    let event = if self.absent {
                        reg::NO_DEV
                    } else if self.nacks {
                        reg::NO_DEV_ACK
                    } else {
                        reg::TRANS_DONE
                    };
                    let enabled = self.registers[reg::INT_ENABLE as usize / 4];
                    self.registers[reg::INT_STATUS as usize / 4] |= event & enabled;
                }
                _ => {}
            }
            match self.registers.get_mut(index) {
                Some(slot) if offset != reg::TX_DATA && offset != reg::AUTO_CONF => {
                    *slot = value;
                    true
                }
                _ => true,
            }
        }
    }

    /// Counts its reads in `reads`, and returns the start time on the first read and a time past
    /// the deadline on every read after it.
    fn clock_expiring_after_first_read(reads: Rc<Cell<u32>>) -> impl FnMut() -> u64 {
        move || {
            reads.set(reads.get() + 1);
            if reads.get() == 1 { 0 } else { WAIT_NS }
        }
    }

    fn clock() -> impl FnMut() -> u64 {
        let mut now = 0;
        move || {
            now += 1_000;
            now
        }
    }

    #[test]
    fn a_transfer_that_completes_as_its_wait_expires_is_not_reported_as_timed_out() {
        let reads = Rc::new(Cell::new(0));
        let mut device = Device {
            late_done: Some((reads.clone(), 2)),
            ..Device::default()
        };
        let mut master = Master::new(
            &mut device,
            clock_expiring_after_first_read(reads),
            BusPolicy::default(),
        );
        assert_eq!(master.send(0x48, &[0x22], true), Ok(()));
    }

    #[test]
    fn a_transfer_that_never_completes_is_reported_as_a_timeout_once_its_wait_expires() {
        let reads = Rc::new(Cell::new(0));
        let mut device = Device {
            late_done: Some((reads.clone(), u32::MAX)),
            ..Device::default()
        };
        let mut master = Master::new(
            &mut device,
            clock_expiring_after_first_read(reads),
            BusPolicy::default(),
        );
        assert_eq!(master.send(0x48, &[0x22], true), Err(Error::Timeout));
    }

    #[test]
    fn a_message_longer_than_the_fifo_is_refused_before_the_bus_is_touched() {
        let mut device = Device::default();
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        let writes = master.regs.writes;
        let long = [0u8; reg::FIFO_DEPTH + 1];
        assert_eq!(master.send(0x48, &long, true), Err(Error::Length));
        assert_eq!(device.writes, writes);
    }

    #[test]
    fn a_controller_whose_master_bit_does_not_stick_reports_its_clock_as_gated() {
        let mut device = Device {
            master_stuck_low: true,
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        assert_eq!(master.start(), Err(Error::Clock));
    }

    #[test]
    fn a_slave_that_refuses_a_data_byte_is_reported_as_a_data_refusal() {
        let mut device = Device {
            nacks: true,
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        assert_eq!(master.send(0x48, &[0x22], true), Err(Error::DataNoAck));
    }

    #[test]
    fn a_slave_that_is_absent_is_reported_as_an_address_refusal() {
        let mut device = Device {
            absent: true,
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        assert_eq!(master.send(0x48, &[0x22], true), Err(Error::AddressNoAck));
    }

    #[test]
    fn a_send_hands_its_bytes_to_the_fifo_in_order_and_leaves_the_bus_open_without_stop() {
        let mut device = Device::default();
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.send(0x48, &[0x60, 0x22], false).unwrap();
        assert_eq!(device.sent, [0x60, 0x22]);
        let launch = device.auto_conf[0];
        assert_eq!(launch & reg::READ_WRITE, 0);
        assert_eq!(launch & reg::STOP_AFTER_TRANS, 0);
    }

    #[test]
    fn a_send_tells_the_controller_the_length_of_its_message() {
        let mut device = Device::default();
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.send(0x48, &[0x60, 0x22], true).unwrap();
        assert_eq!(device.auto_conf[0] & reg::AUTO_LEN_MASK, 2);
    }

    #[test]
    fn a_start_clears_the_bus_timeout_so_a_slow_slave_is_not_aborted() {
        let mut device = Device::default();
        device.registers[reg::TIMEOUT as usize / 4] = reg::TIMEOUT_EN;
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.start().unwrap();
        assert_eq!(
            device.registers[reg::TIMEOUT as usize / 4] & reg::TIMEOUT_EN,
            0
        );
    }

    #[test]
    fn a_start_releases_the_usi_block_from_reset() {
        let mut device = Device {
            usi_con: 1,
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.start().unwrap();
        assert_eq!(device.usi_con, 0);
    }

    #[test]
    fn a_receive_reports_the_most_bytes_the_fifo_held_at_once() {
        let mut device = Device {
            pending: VecDeque::from([9u8; 8]),
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        let mut out = [0u8; 8];
        assert_eq!(master.receive(0x48, &mut out, true), Ok(8));
    }

    #[test]
    fn a_receive_asks_the_controller_for_as_many_bytes_as_it_fills() {
        let mut device = Device {
            pending: VecDeque::from([9u8; 8]),
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        let mut out = [0u8; 8];
        master.receive(0x48, &mut out, true).unwrap();
        assert_eq!(device.auto_conf[0] & reg::AUTO_LEN_MASK, 8);
    }

    #[test]
    fn a_transfer_sets_both_fifo_triggers_to_its_length_up_to_eight() {
        let mut device = Device::default();
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.send(0x48, &[0x60, 0x22], true).unwrap();
        let fifo = device.registers[reg::FIFO_CTL as usize / 4];
        assert_eq!(fifo, 0x0002_0000 | 0x0000_0020 | 0x3);
    }

    #[test]
    fn a_long_transfer_triggers_the_fifo_at_eight_bytes() {
        let mut device = Device {
            pending: VecDeque::from([9u8; 8]),
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        let mut out = [0u8; 8];
        master.receive(0x48, &mut out, true).unwrap();
        let fifo = device.registers[reg::FIFO_CTL as usize / 4];
        assert_eq!(fifo, 0x0008_0080 | 0x3);
    }

    #[test]
    fn the_slave_address_is_written_alone_so_stale_fields_do_not_reach_the_bus() {
        let mut device = Device::default();
        device.registers[reg::ADDR as usize / 4] = 0xFF0F_FFFF;
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        master.send(0x48, &[0x60], true).unwrap();
        assert_eq!(
            device.registers[reg::ADDR as usize / 4],
            0x48 << reg::ADDR_SHIFT
        );
    }

    // Rule: the 9810 latches a finished transfer only into an enabled INT_STATUS bit; a driver that
    // never enables it waits out every transfer and the touch chip is never read.
    // Rule: a bus whose vendor forbids repeated starts must end every message with a stop.
    #[test]
    fn a_bus_that_stops_after_every_message_never_leaves_the_bus_open() {
        let mut device = Device::default();
        let policy = BusPolicy {
            reset_before_message: true,
            stop_after_message: true,
        };
        let mut master = Master::new(&mut device, clock(), policy);
        master.send(0x48, &[0x22], false).unwrap();
        assert!(
            device
                .auto_conf
                .iter()
                .all(|conf| conf & reg::STOP_AFTER_TRANS != 0)
        );
    }

    #[test]
    fn a_transfer_completes_on_a_controller_that_latches_only_enabled_events() {
        let mut device = Device::default();
        device.registers[reg::TRANS_STATUS as usize / 4] = 0x3;
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        assert_eq!(master.send(0x48, &[0x22], false), Ok(()));
        assert_eq!(device.registers[reg::INT_STATUS as usize / 4], 0);
    }

    #[test]
    fn a_receive_returns_the_bytes_the_slave_sent_in_the_order_it_sent_them() {
        let mut device = Device {
            pending: VecDeque::from([1u8, 2, 3, 4, 5, 6, 7, 8]),
            ..Device::default()
        };
        let mut master = Master::new(&mut device, clock(), BusPolicy::default());
        let mut out = [0u8; 8];
        master.receive(0x48, &mut out, true).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_ne!(device.auto_conf[0] & reg::READ_WRITE, 0);
    }
}
