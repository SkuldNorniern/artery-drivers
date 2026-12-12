use crate::register as reg;

/// Register access of the controller, the offset is relative to the controller window.
pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Register,
    PacketLength,
    /// The FIFO did not report data before the deadline.
    Timeout,
    /// The receive buffer and the transmit buffer differ in length.
    Length,
}

/// Bytes moved per FIFO word. The FIFO takes and returns 32-bit words, least significant byte first.
const WORD_BYTES: usize = 4;
/// The longest a FIFO word may take to report data, the vendor's PIO timeout bound.
const WAIT_NS: u64 = 1_000_000_000;

pub struct Master<R, C> {
    regs: R,
    clock: C,
}

impl<R: Registers, C: FnMut() -> u64> Master<R, C> {
    pub fn new(regs: R, clock: C) -> Self {
        Self { regs, clock }
    }

    /// Pulses the command reset bit. The bit is set and then cleared, so the controller is left
    /// running from its reset state and reads back that the clear took effect.
    pub fn reset(&mut self) -> Result<(), Error> {
        self.put(reg::CMD, reg::CMD_RST)?;
        self.put(reg::CMD, 0)?;
        if self.get(reg::CMD)? & reg::CMD_RST != 0 {
            return Err(Error::Register);
        }
        Ok(())
    }

    /// Sets the packet length of the next transfer, keeping the other CFG1 bits.
    pub fn set_packet_length(&mut self, bytes: u32) -> Result<(), Error> {
        let cfg1 = self.get(reg::CFG1)?;
        let value = reg::with_packet_length(cfg1, bytes).ok_or(Error::PacketLength)?;
        self.put(reg::CFG1, value)
    }

    /// Moves `tx` out and `rx` in, one FIFO word at a time. Each word is started with ACT when the
    /// controller is idle and RESUME when it is paused, then the transfer polls STATUS1 for data
    /// until the deadline of `WAIT_NS`.
    pub fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
        if tx.len() != rx.len() {
            return Err(Error::Length);
        }
        for (tx_chunk, rx_chunk) in tx.chunks(WORD_BYTES).zip(rx.chunks_mut(WORD_BYTES)) {
            self.set_packet_length(tx_chunk.len() as u32)?;
            let mut word = [0u8; WORD_BYTES];
            word[..tx_chunk.len()].copy_from_slice(tx_chunk);
            self.put(reg::TX_DATA, u32::from_le_bytes(word))?;
            let start = if self.get(reg::STATUS0)? & reg::STATUS0_PAUSED != 0 {
                reg::CMD_RESUME
            } else {
                reg::CMD_ACT
            };
            let command = self.get(reg::CMD)?;
            self.put(reg::CMD, command | start)?;
            self.wait_for_data()?;
            let received = self.get(reg::RX_DATA)?.to_le_bytes();
            rx_chunk.copy_from_slice(&received[..rx_chunk.len()]);
        }
        Ok(())
    }

    /// The expiry is sampled before STATUS1 is read, so data that lands at the deadline is still
    /// taken rather than reported as a timeout.
    fn wait_for_data(&mut self) -> Result<(), Error> {
        let deadline = (self.clock)().saturating_add(WAIT_NS);
        loop {
            let expired = (self.clock)() >= deadline;
            if self.get(reg::STATUS1)? != 0 {
                return Ok(());
            }
            if expired {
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

    /// A clock that advances 1 ms on every read, so a FIFO that never reports data passes the
    /// deadline after about a thousand reads.
    fn ticking_clock() -> impl FnMut() -> u64 {
        let mut now = 0;
        move || {
            now += 1_000_000;
            now
        }
    }

    /// A controller that loops every started word back: the FIFO latches the transmitted word,
    /// STATUS1 turns nonzero when a start is written, and RX_DATA returns the latched word.
    struct Loopback {
        regs: [u32; 0x44 / 4],
        paused: bool,
        stall: bool,
        refuse_writes: bool,
    }

    impl Loopback {
        fn new() -> Self {
            Self {
                regs: [0; 0x44 / 4],
                paused: false,
                stall: false,
                refuse_writes: false,
            }
        }

        fn slot(offset: u32) -> usize {
            offset as usize / 4
        }
    }

    impl Registers for Loopback {
        fn get(&mut self, offset: u32) -> Option<u32> {
            match offset {
                reg::STATUS0 if self.paused => Some(reg::STATUS0_PAUSED),
                reg::STATUS0 => Some(0),
                _ => self.regs.get(Self::slot(offset)).copied(),
            }
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            if self.refuse_writes {
                return false;
            }
            match offset {
                reg::CMD if value & (reg::CMD_ACT | reg::CMD_RESUME) != 0 => {
                    self.regs[Self::slot(reg::CMD)] = value;
                    self.regs[Self::slot(reg::STATUS1)] = u32::from(!self.stall);
                    self.regs[Self::slot(reg::RX_DATA)] = self.regs[Self::slot(reg::TX_DATA)];
                    true
                }
                _ => match self.regs.get_mut(Self::slot(offset)) {
                    Some(slot) => {
                        *slot = value;
                        true
                    }
                    None => false,
                },
            }
        }
    }

    #[test]
    fn a_reset_pulse_leaves_the_command_reset_bit_clear_at_the_end() {
        let mut master = Master::new(Loopback::new(), ticking_clock());
        master.reset().expect("the reset pulse completes");
        assert_eq!(master.regs.regs[Loopback::slot(reg::CMD)] & reg::CMD_RST, 0);
    }

    #[test]
    fn a_reset_pulse_reports_a_refused_write() {
        let mut model = Loopback::new();
        model.refuse_writes = true;
        let mut master = Master::new(model, ticking_clock());
        assert_eq!(master.reset(), Err(Error::Register));
    }

    #[test]
    fn the_packet_length_field_holds_the_length_minus_one_in_bits_31_to_16() {
        let mut model = Loopback::new();
        model.regs[Loopback::slot(reg::CFG1)] = 0x0000_00ff;
        let mut master = Master::new(model, ticking_clock());
        master.set_packet_length(0x1235).expect("fits the field");
        assert_eq!(master.regs.regs[Loopback::slot(reg::CFG1)], 0x1234_00ff);
    }

    #[test]
    fn a_zero_or_oversized_packet_length_is_refused_without_a_write() {
        let mut master = Master::new(Loopback::new(), ticking_clock());
        assert_eq!(master.set_packet_length(0), Err(Error::PacketLength));
        assert_eq!(master.set_packet_length(0x1_0001), Err(Error::PacketLength));
        assert_eq!(master.regs.regs[Loopback::slot(reg::CFG1)], 0);
    }

    #[test]
    fn bytes_sent_through_a_loopback_come_back_in_order_across_word_boundaries() {
        let tx = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
        let mut rx = [0u8; 7];
        let mut master = Master::new(Loopback::new(), ticking_clock());
        master.transfer(&tx, &mut rx).expect("loopback completes");
        assert_eq!(rx, tx);
    }

    #[test]
    fn a_paused_controller_is_resumed_and_an_idle_one_is_started() {
        let mut paused = Loopback::new();
        paused.paused = true;
        let mut master = Master::new(paused, ticking_clock());
        master.transfer(&[1], &mut [0]).expect("loopback completes");
        assert_eq!(
            master.regs.regs[Loopback::slot(reg::CMD)] & reg::CMD_RESUME,
            reg::CMD_RESUME
        );

        let mut master = Master::new(Loopback::new(), ticking_clock());
        master.transfer(&[1], &mut [0]).expect("loopback completes");
        assert_eq!(
            master.regs.regs[Loopback::slot(reg::CMD)] & reg::CMD_ACT,
            reg::CMD_ACT
        );
    }

    #[test]
    fn a_fifo_that_never_reports_data_times_out_at_the_deadline() {
        let mut model = Loopback::new();
        model.stall = true;
        let mut master = Master::new(model, ticking_clock());
        assert_eq!(master.transfer(&[1], &mut [0]), Err(Error::Timeout));
    }

    #[test]
    fn a_fifo_that_reports_data_before_the_deadline_returns_the_data() {
        let mut master = Master::new(Loopback::new(), ticking_clock());
        let mut rx = [0u8; 1];
        master.transfer(&[0x5a], &mut rx).expect("data arrives");
        assert_eq!(rx, [0x5a]);
    }

    #[test]
    fn a_receive_buffer_of_another_length_is_refused_before_any_write() {
        let mut master = Master::new(Loopback::new(), ticking_clock());
        assert_eq!(master.transfer(&[1, 2], &mut [0]), Err(Error::Length));
        assert_eq!(master.regs.regs[Loopback::slot(reg::TX_DATA)], 0);
    }
}
