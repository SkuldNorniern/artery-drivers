//! Polled client of one ACPM IPC channel. The queues and their pointers live in the firmware's
//! SRAM window, and the doorbell and interrupt clear are registers of the ACPM mailbox window.
//! The firmware's table gives the pointers, so no address is built into this crate.

use crate::request::{
    SEQ_MASK, SEQ_SHIFT, read_words, response_status, response_value, write_words,
};

/// Offset of the framework table in the SRAM window (`initdata-base` of the DT node).
const FRAMEWORK_OFFSET: u64 = 0x7F00;
/// Field offsets of `struct acpm_framework` (fw_header/framework.h): the table of channels and
/// the number of application channels.
const FRAMEWORK_CHANNELS: u64 = 8;
const FRAMEWORK_AP_MAX: u64 = 24;
/// Size and field offsets of one `struct ipc_channel`. The `ap_tx` queue is written by the
/// application and the `ap_rx` queue by the firmware.
const ENTRY_BYTES: u64 = 64;
const ENTRY_ID: u64 = 0;
const ENTRY_AP_TX_REAR: u64 = 16;
const ENTRY_AP_TX_FRONT: u64 = 20;
const ENTRY_AP_TX_BASE: u64 = 24;
const ENTRY_AP_RX_REAR: u64 = 40;
const ENTRY_AP_RX_FRONT: u64 = 44;
const ENTRY_AP_RX_BASE: u64 = 48;
const ENTRY_QUEUE_LEN: u64 = 52;
const ENTRY_ELEM_BYTES: u64 = 56;

const MAILBOX_INTGR0: u64 = 0x08;
const MAILBOX_INTCR1: u64 = 0x20;
/// Sequence numbers run 1..=SEQ_LAST; the firmware echoes them in its reply.
const SEQ_LAST: u32 = 63;
/// Queue checks before the reply is given up on. A reply comes in microseconds.
const POLL_LIMIT: u32 = 200_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Sram,
    Mailbox,
}

/// Four-byte register access to the two windows. The caller maps each region to its grant.
pub trait Memory {
    fn get(&mut self, region: Region, offset: u64) -> Option<u32>;
    fn put(&mut self, region: Region, offset: u64, value: u32) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Memory,
    NoChannel,
    BadTable,
    QueueFull,
    Timeout,
    /// The firmware answered with a nonzero status byte.
    Refused(u8),
    /// The requested voltage is not a step of the regulator.
    OutOfRange,
}

#[derive(Clone, Copy)]
struct Queue {
    rear: u64,
    front: u64,
    base: u64,
    len: u32,
    elem: u64,
}

pub struct Channel<M> {
    memory: M,
    id: u32,
    tx: Queue,
    rx: Queue,
    seq: u32,
    last: [u32; 2],
    discarded: u32,
}

fn word<M: Memory>(memory: &mut M, region: Region, offset: u64) -> Result<u32, Error> {
    memory.get(region, offset).ok_or(Error::Memory)
}

fn store<M: Memory>(memory: &mut M, region: Region, offset: u64, value: u32) -> Result<(), Error> {
    if memory.put(region, offset, value) {
        Ok(())
    } else {
        Err(Error::Memory)
    }
}

fn queue<M: Memory>(
    memory: &mut M,
    entry: u64,
    rear: u64,
    front: u64,
    base: u64,
) -> Result<Queue, Error> {
    let len = word(memory, Region::Sram, entry + ENTRY_QUEUE_LEN)?;
    let elem = word(memory, Region::Sram, entry + ENTRY_ELEM_BYTES)?;
    if len == 0 || elem < 8 || elem % 4 != 0 {
        return Err(Error::BadTable);
    }
    Ok(Queue {
        rear: u64::from(word(memory, Region::Sram, entry + rear)?),
        front: u64::from(word(memory, Region::Sram, entry + front)?),
        base: u64::from(word(memory, Region::Sram, entry + base)?),
        len,
        elem: u64::from(elem),
    })
}

impl<M: Memory> Channel<M> {
    /// Finds channel `id` in the firmware's table and reads its queue layout.
    pub fn open(mut memory: M, id: u32) -> Result<Self, Error> {
        let table = u64::from(word(
            &mut memory,
            Region::Sram,
            FRAMEWORK_OFFSET + FRAMEWORK_CHANNELS,
        )?);
        let count = word(
            &mut memory,
            Region::Sram,
            FRAMEWORK_OFFSET + FRAMEWORK_AP_MAX,
        )?;
        for index in 0..u64::from(count) {
            let entry = table + index * ENTRY_BYTES;
            if word(&mut memory, Region::Sram, entry + ENTRY_ID)? != id {
                continue;
            }
            let tx = queue(
                &mut memory,
                entry,
                ENTRY_AP_TX_REAR,
                ENTRY_AP_TX_FRONT,
                ENTRY_AP_TX_BASE,
            )?;
            let rx = queue(
                &mut memory,
                entry,
                ENTRY_AP_RX_REAR,
                ENTRY_AP_RX_FRONT,
                ENTRY_AP_RX_BASE,
            )?;
            let mut channel = Self {
                memory,
                id,
                tx,
                rx,
                seq: 0,
                last: [0; 2],
                discarded: 0,
            };
            channel.discard_queued_replies()?;
            return Ok(channel);
        }
        Err(Error::NoChannel)
    }

    /// Reads one PMIC register.
    pub fn read(&mut self, pmic_type: u8, register: u8) -> Result<u8, Error> {
        let reply = self.exchange(read_words(pmic_type, register))?;
        match response_status(reply) {
            0 => Ok(response_value(reply)),
            status => Err(Error::Refused(status)),
        }
    }

    /// Writes `value` to one PMIC register. The firmware's status byte decides the result.
    pub fn write(&mut self, pmic_type: u8, register: u8, value: u8) -> Result<(), Error> {
        let reply = self.exchange(write_words(pmic_type, register, value))?;
        match response_status(reply) {
            0 => Ok(()),
            status => Err(Error::Refused(status)),
        }
    }

    /// Replies that were queued before this channel was opened and were discarded at open. A reply
    /// matches a request by its sequence number, and this channel numbers its requests from 1, so
    /// a reply left by an earlier owner could otherwise be taken as the answer to a new request.
    pub fn discarded_replies(&self) -> u32 {
        self.discarded
    }

    fn discard_queued_replies(&mut self) -> Result<(), Error> {
        let rx = self.rx;
        loop {
            let front = word(&mut self.memory, Region::Sram, rx.front)?;
            let rear = word(&mut self.memory, Region::Sram, rx.rear)?;
            if front >= rx.len || rear >= rx.len {
                return Err(Error::BadTable);
            }
            if rear == front {
                return Ok(());
            }
            store(&mut self.memory, Region::Sram, rx.rear, (rear + 1) % rx.len)?;
            self.discarded += 1;
        }
    }

    /// The two words of the reply to the last request, as the firmware wrote them, whether or
    /// not the firmware refused it. Zero before the first request.
    pub fn last_reply(&self) -> [u32; 2] {
        self.last
    }

    /// Sends one request with the next sequence number and returns the second word of its reply.
    fn exchange(&mut self, [first, second]: [u32; 2]) -> Result<u32, Error> {
        self.seq = if self.seq >= SEQ_LAST {
            1
        } else {
            self.seq + 1
        };
        self.push([first | (self.seq << SEQ_SHIFT), second])?;
        self.last = self.pop(self.seq)?;
        Ok(self.last[1])
    }

    fn push(&mut self, words: [u32; 2]) -> Result<(), Error> {
        let tx = self.tx;
        let front = word(&mut self.memory, Region::Sram, tx.front)?;
        let rear = word(&mut self.memory, Region::Sram, tx.rear)?;
        let next = (front + 1) % tx.len;
        if next == rear {
            return Err(Error::QueueFull);
        }
        let slot = tx.base + u64::from(front) * tx.elem;
        for index in 0..tx.elem / 4 {
            let value = words.get(index as usize).copied().unwrap_or(0);
            store(&mut self.memory, Region::Sram, slot + index * 4, value)?;
        }
        store(&mut self.memory, Region::Sram, tx.front, next)?;
        store(
            &mut self.memory,
            Region::Mailbox,
            MAILBOX_INTGR0,
            (1 << self.id) << 16,
        )
    }

    /// Takes the reply with sequence `seq` from the head of the receive queue. Replies to
    /// earlier requests that were given up on are consumed and skipped.
    fn pop(&mut self, seq: u32) -> Result<[u32; 2], Error> {
        let rx = self.rx;
        for _ in 0..POLL_LIMIT {
            let front = word(&mut self.memory, Region::Sram, rx.front)?;
            let rear = word(&mut self.memory, Region::Sram, rx.rear)?;
            if rear == front {
                continue;
            }
            let slot = rx.base + u64::from(rear) * rx.elem;
            let first = word(&mut self.memory, Region::Sram, slot)?;
            let second = word(&mut self.memory, Region::Sram, slot + 4)?;
            let next = (rear + 1) % rx.len;
            store(&mut self.memory, Region::Sram, rx.rear, next)?;
            if next == front {
                store(
                    &mut self.memory,
                    Region::Mailbox,
                    MAILBOX_INTCR1,
                    1 << self.id,
                )?;
            }
            if (first >> SEQ_SHIFT) & SEQ_MASK == seq {
                return Ok([first, second]);
            }
        }
        Err(Error::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: u64 = 0x100;
    const TX_REAR: u64 = 0x200;
    const TX_FRONT: u64 = 0x204;
    const TX_BASE: u64 = 0x300;
    const RX_REAR: u64 = 0x210;
    const RX_FRONT: u64 = 0x214;
    const RX_BASE: u64 = 0x400;
    const LEN: u32 = 8;
    const ELEM: u32 = 16;

    /// The SRAM window of a firmware with one application channel, id 2, and a mailbox whose
    /// doorbell makes the firmware answer the request it finds at the tail of the transmit queue.
    struct Firmware {
        sram: Vec<u32>,
        answer: fn(u8) -> u8,
    }

    impl Firmware {
        fn new(answer: fn(u8) -> u8) -> Self {
            let mut sram = vec![0u32; 0x3_0000 / 4];
            let framework = (FRAMEWORK_OFFSET / 4) as usize;
            sram[framework + (FRAMEWORK_CHANNELS / 4) as usize] = TABLE as u32;
            sram[framework + (FRAMEWORK_AP_MAX / 4) as usize] = 1;
            let entry = (TABLE / 4) as usize;
            sram[entry] = 2;
            sram[entry + (ENTRY_AP_TX_REAR / 4) as usize] = TX_REAR as u32;
            sram[entry + (ENTRY_AP_TX_FRONT / 4) as usize] = TX_FRONT as u32;
            sram[entry + (ENTRY_AP_TX_BASE / 4) as usize] = TX_BASE as u32;
            sram[entry + (ENTRY_AP_RX_REAR / 4) as usize] = RX_REAR as u32;
            sram[entry + (ENTRY_AP_RX_FRONT / 4) as usize] = RX_FRONT as u32;
            sram[entry + (ENTRY_AP_RX_BASE / 4) as usize] = RX_BASE as u32;
            sram[entry + (ENTRY_QUEUE_LEN / 4) as usize] = LEN;
            sram[entry + (ENTRY_ELEM_BYTES / 4) as usize] = ELEM;
            Self { sram, answer }
        }

        fn at(&self, offset: u64) -> u32 {
            self.sram[(offset / 4) as usize]
        }

        fn set(&mut self, offset: u64, value: u32) {
            self.sram[(offset / 4) as usize] = value;
        }
    }

    impl Memory for Firmware {
        fn get(&mut self, region: Region, offset: u64) -> Option<u32> {
            match region {
                Region::Sram => Some(self.at(offset)),
                Region::Mailbox => Some(0),
            }
        }

        fn put(&mut self, region: Region, offset: u64, value: u32) -> bool {
            match region {
                Region::Sram => {
                    self.set(offset, value);
                    true
                }
                Region::Mailbox => {
                    if offset == MAILBOX_INTGR0 {
                        self.answer_head();
                    }
                    true
                }
            }
        }
    }

    impl Firmware {
        fn answer_head(&mut self) {
            let front = self.at(TX_FRONT);
            let request = (front + LEN - 1) % LEN;
            let slot = TX_BASE + u64::from(request) * u64::from(ELEM);
            let first = self.at(slot);
            let sequence = (first >> SEQ_SHIFT) & SEQ_MASK;
            let value = (self.answer)(first as u8);
            let rx_front = self.at(RX_FRONT);
            let reply = RX_BASE + u64::from(rx_front) * u64::from(ELEM);
            self.set(reply, sequence << SEQ_SHIFT);
            self.set(reply + 4, u32::from(value) << 8);
            self.set(RX_FRONT, (rx_front + 1) % LEN);
        }
    }

    fn volts_selector(register: u8) -> u8 {
        if register == 0x6C { 0x2C } else { 0x30 }
    }

    // The value read is the one the firmware answers for the request's register, and the reply
    // is taken only when its sequence matches the request's.
    #[test]
    fn a_read_returns_the_value_answered_for_its_own_register() {
        let mut channel =
            Channel::open(Firmware::new(volts_selector), 2).unwrap_or_else(|_| panic!());
        assert_eq!(channel.read(0, 0x6C), Ok(0x2C));
        assert_eq!(channel.read(0, 0x74), Ok(0x30));
    }

    // The reply words of the last request are kept whole, so a caller can log what the firmware
    // wrote even when the status refuses the request.
    #[test]
    fn the_last_reply_keeps_both_words_the_firmware_wrote() {
        let mut channel =
            Channel::open(Firmware::new(volts_selector), 2).unwrap_or_else(|_| panic!());
        assert_eq!(channel.last_reply(), [0, 0]);
        assert_eq!(channel.read(0, 0x6C), Ok(0x2C));
        assert_eq!(channel.last_reply(), [1 << SEQ_SHIFT, 0x2C << 8]);
    }

    // A reply left in the queue by an earlier owner, with the sequence number this channel
    // is about to use, is discarded at open and never returned as the answer.
    #[test]
    fn a_reply_queued_before_open_with_the_next_sequence_is_not_the_answer() {
        let mut firmware = Firmware::new(volts_selector);
        firmware.set(RX_BASE, 1 << SEQ_SHIFT);
        firmware.set(RX_BASE + 4, 0);
        firmware.set(RX_FRONT, 1);
        let mut channel = Channel::open(firmware, 2).unwrap_or_else(|_| panic!());
        assert_eq!(channel.discarded_replies(), 1);
        assert_eq!(channel.read(0, 0x6C), Ok(0x2C));
    }

    // A reply left in the queue by an earlier request
    #[test]
    fn a_stale_reply_ahead_of_the_answer_is_skipped() {
        let mut firmware = Firmware::new(volts_selector);
        firmware.set(RX_BASE, 9 << SEQ_SHIFT);
        firmware.set(RX_BASE + 4, 0xEE << 8);
        firmware.set(RX_FRONT, 1);
        let mut channel = Channel::open(firmware, 2).unwrap_or_else(|_| panic!());
        assert_eq!(channel.read(0, 0x6C), Ok(0x2C));
    }

    /// The firmware packs its channel table at the size of `struct ipc_channel`, so a channel
    /// after the first is found at that stride and not at any other.
    #[test]
    fn a_channel_after_the_first_is_found_at_the_table_stride() {
        const FIRMWARE_ENTRY_BYTES: u64 = 64;
        let mut firmware = Firmware::new(volts_selector);
        let first = TABLE;
        let second = TABLE + FIRMWARE_ENTRY_BYTES;
        for field in [
            ENTRY_ID,
            ENTRY_AP_TX_REAR,
            ENTRY_AP_TX_FRONT,
            ENTRY_AP_TX_BASE,
            ENTRY_AP_RX_REAR,
            ENTRY_AP_RX_FRONT,
            ENTRY_AP_RX_BASE,
            ENTRY_QUEUE_LEN,
            ENTRY_ELEM_BYTES,
        ] {
            let value = firmware.at(first + field);
            firmware.set(second + field, value);
            firmware.set(first + field, 0);
        }
        firmware.set(FRAMEWORK_OFFSET + FRAMEWORK_AP_MAX, 2);

        let channel = Channel::open(firmware, 2).expect("channel 2 is the second table entry");
        assert_eq!(channel.tx.base, TX_BASE);
        assert_eq!(channel.rx.base, RX_BASE);
    }
}
