use crate::register as reg;

const WAIT_NS: u64 = 10_000_000;

pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Length,
    Register,
    Clock,
    Timeout,
}

pub struct Master<R, C> {
    regs: R,
    clock: C,
}

impl<R: Registers, C: FnMut() -> u64> Master<R, C> {
    pub fn new(regs: R, clock: C) -> Self {
        Self { regs, clock }
    }

    /// Resets the channel, enables its clock at `prescaler` and leaves interrupts off. Mode 0,
    /// byte transfers, chip select under software control and deasserted.
    pub fn start(&mut self, prescaler: u8) -> Result<(), Error> {
        self.put(reg::CH_CFG, reg::CH_SW_RST)?;
        self.put(reg::CH_CFG, 0)?;
        self.put(
            reg::CLK_CFG,
            reg::CLK_ENCLK | (u32::from(prescaler) & reg::CLK_PSR_MASK),
        )?;
        if self.get(reg::CLK_CFG)? & reg::CLK_ENCLK == 0 {
            return Err(Error::Clock);
        }
        self.put(reg::MODE_CFG, 0)?;
        self.put(reg::INT_EN, 0)?;
        self.put(reg::SLAVE_SEL, reg::SLAVE_SIG_INACT)
    }

    /// Full-duplex transfer: every byte is clocked out, and the byte clocked in replaces it in
    /// `bytes`. Chip select is asserted for the whole transfer. The channel and chip select are
    /// switched off again even when a byte times out.
    pub fn exchange(&mut self, bytes: &mut [u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let count = u32::try_from(bytes.len())
            .ok()
            .filter(|count| *count <= reg::PACKET_CNT_MASK)
            .ok_or(Error::Length)?;
        self.put(reg::PACKET_CNT, reg::PACKET_CNT_EN | count)?;
        self.put(reg::SLAVE_SEL, 0)?;
        self.put(reg::CH_CFG, reg::CH_TXCH_ON | reg::CH_RXCH_ON)?;
        let result = self.clock_bytes(bytes);
        let stopped = self.put(reg::CH_CFG, 0);
        let released = self.put(reg::SLAVE_SEL, reg::SLAVE_SIG_INACT);
        result.and(stopped).and(released)
    }

    fn clock_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Error> {
        for byte in bytes.iter_mut() {
            self.wait(reg::ST_TX_FIFORDY)?;
            self.put(reg::TX_DATA, u32::from(*byte))?;
            self.wait(reg::ST_RX_FIFORDY)?;
            *byte = self.get(reg::RX_DATA)? as u8;
        }
        Ok(())
    }

    fn wait(&mut self, ready: u32) -> Result<(), Error> {
        let deadline = (self.clock)().saturating_add(WAIT_NS);
        loop {
            if self.get(reg::STATUS)? & ready != 0 {
                return Ok(());
            }
            if (self.clock)() >= deadline {
                return Err(Error::Timeout);
            }
        }
    }

    fn get(&mut self, offset: u32) -> Result<u32, Error> {
        self.regs.get(offset).ok_or(Error::Register)
    }

    fn put(&mut self, offset: u32, value: u32) -> Result<(), Error> {
        if self.regs.put(offset, value) {
            Ok(())
        } else {
            Err(Error::Register)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A slave that answers each byte with the byte plus one, one FIFO entry at a time.
    struct Echo {
        latch: u32,
        status: u32,
        packets: Cell<u32>,
    }

    impl Registers for Echo {
        fn get(&mut self, offset: u32) -> Option<u32> {
            match offset {
                reg::STATUS => Some(self.status),
                reg::RX_DATA => Some(self.latch),
                _ => Some(0),
            }
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            if offset == reg::TX_DATA {
                self.latch = (value + 1) & 0xff;
            }
            if offset == reg::PACKET_CNT {
                self.packets.set(value & reg::PACKET_CNT_MASK);
            }
            true
        }
    }

    #[test]
    fn exchange_returns_each_byte_clocked_back_in_order() {
        let echo = Echo {
            latch: 0,
            status: reg::ST_TX_FIFORDY | reg::ST_RX_FIFORDY,
            packets: Cell::new(0),
        };
        let mut master = Master::new(echo, || 0);
        let mut bytes = [1u8, 2, 3];
        master.exchange(&mut bytes).expect("exchange");
        assert_eq!(bytes, [2, 3, 4]);
    }

    #[test]
    fn wait_gives_up_when_the_fifo_never_becomes_ready() {
        let stuck = Echo {
            latch: 0,
            status: 0,
            packets: Cell::new(0),
        };
        let mut now = 0u64;
        let mut master = Master::new(stuck, move || {
            now += WAIT_NS / 4;
            now
        });
        let mut bytes = [0xaau8];
        assert_eq!(master.exchange(&mut bytes), Err(Error::Timeout));
    }
}
