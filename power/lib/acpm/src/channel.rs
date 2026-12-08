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
const FRAMEWORK_PLUGINS: u64 = 0;
const FRAMEWORK_PLUGIN_COUNT: u64 = 4;
const FRAMEWORK_CHANNELS: u64 = 8;
const FRAMEWORK_AP_MAX: u64 = 24;
/// Size of one `struct ipc_channel` in the firmware's table: four header words, the 13-word
/// `channel_info`, and `ap_poll`. Entries are packed at this stride.
const ENTRY_BYTES: u64 = 72;
const PLUGIN_BYTES: u64 = 48;
const NAME_BYTES: u64 = 16;

/// The length of the ACPM SRAM window the driver is granted. Firmware pointers are offsets into it,
/// and a read past it, or at an offset the bus does not back, is never made.
pub const SRAM_WINDOW_BYTES: u64 = 0x3_0000;
/// Field offsets inside one entry. The `ap_tx` queue is written by the application and the
/// `ap_rx` queue by the firmware.
const ENTRY_ID: u64 = 0;
const ENTRY_AP_TX_REAR: u64 = 16;
const ENTRY_AP_TX_FRONT: u64 = 20;
const ENTRY_AP_TX_BASE: u64 = 24;
const ENTRY_AP_RX_REAR: u64 = 40;
const ENTRY_AP_RX_FRONT: u64 = 44;
const ENTRY_AP_RX_BASE: u64 = 48;
const ENTRY_QUEUE_LEN: u64 = 52;
const ENTRY_ELEM_BYTES: u64 = 56;

/// Doorbell register offset in the mailbox window. The firmware rings a channel by a write of
/// its bit, shifted into the upper half, to this register.
pub const DOORBELL_OFFSET: u32 = 0x08;
const MAILBOX_INTCR1: u64 = 0x20;
const MAILBOX_INTSR1: u64 = 0x28;

/// The mailbox registers the diagnostic reads, with their names as the stock header gives them.
pub const MAILBOX_REGISTERS: [(&str, u64); 6] = [
    ("INTGR0", 0x08),
    ("INTSR0", 0x14),
    ("INTMSR0", 0x18),
    ("INTGR1", 0x1C),
    ("INTSR1", 0x28),
    ("INTMSR1", 0x2C),
];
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
    /// A table or ring value failed the named check. `value` is what was read and `limit` is the
    /// bound it failed against.
    BadTable {
        check: &'static str,
        value: u32,
        limit: u32,
    },
    QueueFull,
    Timeout,
    /// The firmware answered with a nonzero status byte.
    Refused(u8),
    /// The requested voltage is not a step of the regulator.
    OutOfRange,
}

/// Ring slots a snapshot holds. The S9 channel 2 ring has five.
pub const RING_SNAPSHOT_SLOTS: usize = 8;

/// Plugin table slots read; a firmware reporting more plugins than this is refused.
pub const PLUGIN_SLOTS: usize = 16;

/// One plugin of the firmware, from `struct plugin`. `name` holds the first 16 bytes at `fw_name`,
/// and is `None` when the plugin names no firmware (a zero `fw_name`).
#[derive(Clone, Copy, Default)]
pub struct Plugin {
    pub id: u32,
    pub base: u32,
    pub is_attached: u32,
    pub size: u32,
    pub stay_attached: u32,
    pub fw_name: u32,
    pub name: Option<[u32; 4]>,
}

pub struct Plugins {
    pub count: u32,
    pub entries: [Plugin; PLUGIN_SLOTS],
}

/// The receive ring at one instant: the pointer words and the first four words of each slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxSnapshot {
    pub front: u32,
    pub rear: u32,
    pub len: u32,
    pub elements: [[u32; 4]; RING_SNAPSHOT_SLOTS],
}

/// One ring as the firmware left it: where its pointer words are, and what they hold now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    pub base: u32,
    pub front: u32,
    pub rear: u32,
    pub len: u32,
    pub elem: u32,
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
    entry: u64,
    tx: Queue,
    rx: Queue,
    seq: u32,
    last: Option<[u32; 2]>,
    discarded: u32,
    doorbell_mailbox: [u32; 6],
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
    if len == 0 {
        return Err(Error::BadTable {
            check: "queue length is zero",
            value: 0,
            limit: 1,
        });
    }
    if elem < 8 {
        return Err(Error::BadTable {
            check: "queue element below 8 bytes",
            value: elem,
            limit: 8,
        });
    }
    if elem % 4 != 0 {
        return Err(Error::BadTable {
            check: "queue element not a whole word",
            value: elem,
            limit: 4,
        });
    }
    Ok(Queue {
        rear: u64::from(word(memory, Region::Sram, entry + rear)?),
        front: u64::from(word(memory, Region::Sram, entry + front)?),
        base: u64::from(word(memory, Region::Sram, entry + base)?),
        len,
        elem: u64::from(elem),
    })
}

fn sram_words<M: Memory, const N: usize>(memory: &mut M, offset: u64) -> Result<[u32; N], Error> {
    let mut words = [0; N];
    for (index, slot) in words.iter_mut().enumerate() {
        *slot = word(memory, Region::Sram, offset + index as u64 * 4)?;
    }
    Ok(words)
}

/// The sequence number of the last request written to the transmit queue. The firmware never
/// touches transmit slots, so the value survives a reopen and the next request continues from it.
fn last_sequence<M: Memory>(memory: &mut M, tx: Queue) -> Result<u32, Error> {
    let front = word(memory, Region::Sram, tx.front)?;
    if front >= tx.len {
        return Err(Error::BadTable {
            check: "transmit queue front past its length",
            value: front,
            limit: tx.len,
        });
    }
    let last = (front + tx.len - 1) % tx.len;
    let first = word(memory, Region::Sram, tx.base + u64::from(last) * tx.elem)?;
    Ok((first >> SEQ_SHIFT) & SEQ_MASK)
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
            let seq = last_sequence(&mut memory, tx)?;
            let mut channel = Self {
                memory,
                id,
                entry,
                tx,
                rx,
                seq,
                last: None,
                discarded: 0,
                doorbell_mailbox: [0; 6],
            };
            channel.discard_queued_replies()?;
            return Ok(channel);
        }
        Err(Error::NoChannel)
    }

    /// The 18 words of this channel's table entry, as the firmware wrote them.
    pub fn table_entry(&mut self) -> Result<[u32; 18], Error> {
        sram_words(&mut self.memory, self.entry)
    }

    /// The first eight words of the firmware's framework header, as the firmware wrote them.
    pub fn framework(&mut self) -> Result<[u32; 8], Error> {
        sram_words(&mut self.memory, FRAMEWORK_OFFSET)
    }

    /// The firmware's plugin table, read from the framework header's plugin pointer and count.
    pub fn plugins(&mut self) -> Result<Plugins, Error> {
        let table = u64::from(word(
            &mut self.memory,
            Region::Sram,
            FRAMEWORK_OFFSET + FRAMEWORK_PLUGINS,
        )?);
        let count = word(
            &mut self.memory,
            Region::Sram,
            FRAMEWORK_OFFSET + FRAMEWORK_PLUGIN_COUNT,
        )?;
        if count as usize > PLUGIN_SLOTS {
            return Err(Error::BadTable {
                check: "plugin count past the table slots",
                value: count,
                limit: PLUGIN_SLOTS as u32,
            });
        }
        if table + u64::from(count) * PLUGIN_BYTES > SRAM_WINDOW_BYTES {
            return Err(Error::BadTable {
                check: "plugin table past the SRAM window",
                value: table as u32,
                limit: SRAM_WINDOW_BYTES as u32,
            });
        }
        let mut entries = [Plugin::default(); PLUGIN_SLOTS];
        for (index, slot) in entries.iter_mut().enumerate().take(count as usize) {
            let at = table + index as u64 * PLUGIN_BYTES;
            let fw_name = word(&mut self.memory, Region::Sram, at + 44)?;
            let name = match u64::from(fw_name) {
                0 => None,
                offset if offset + NAME_BYTES > SRAM_WINDOW_BYTES => {
                    return Err(Error::BadTable {
                        check: "plugin name past the SRAM window",
                        value: fw_name,
                        limit: SRAM_WINDOW_BYTES as u32,
                    });
                }
                offset => Some(sram_words(&mut self.memory, offset)?),
            };
            *slot = Plugin {
                id: word(&mut self.memory, Region::Sram, at)?,
                base: word(&mut self.memory, Region::Sram, at + 4)?,
                is_attached: word(&mut self.memory, Region::Sram, at + 32)? & 0xFF,
                size: word(&mut self.memory, Region::Sram, at + 36)?,
                stay_attached: word(&mut self.memory, Region::Sram, at + 40)? & 0xFF,
                fw_name,
                name,
            };
        }
        Ok(Plugins { count, entries })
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

    /// Replies that were discarded unread: those queued before this channel was opened, and those
    /// that arrived after an earlier request was given up on. A reply matches a request by its
    /// sequence number, so a discarded reply can never be taken as the answer to a new request.
    pub fn discarded_replies(&self) -> u32 {
        self.discarded
    }

    fn discard_queued_replies(&mut self) -> Result<(), Error> {
        let rx = self.rx;
        loop {
            let front = word(&mut self.memory, Region::Sram, rx.front)?;
            let rear = word(&mut self.memory, Region::Sram, rx.rear)?;
            if front >= rx.len {
                return Err(Error::BadTable {
                    check: "reply queue front past its length",
                    value: front,
                    limit: rx.len,
                });
            }
            if rear >= rx.len {
                return Err(Error::BadTable {
                    check: "reply queue rear past its length",
                    value: rear,
                    limit: rx.len,
                });
            }
            if rear == front {
                return Ok(());
            }
            store(&mut self.memory, Region::Sram, rx.rear, (rear + 1) % rx.len)?;
            self.discarded += 1;
        }
    }

    /// The two words of the reply to the last request, as the firmware wrote them, whether or
    /// not the firmware refused it. `None` when no reply was taken for the last request: none was
    /// sent yet, or none arrived before the timeout.
    pub fn last_reply(&self) -> Option<[u32; 2]> {
        self.last
    }

    /// The channel id, which is also its bit in the doorbell and interrupt registers.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The word written to the doorbell to ring this channel.
    pub fn doorbell_word(&self) -> u32 {
        (1 << self.id) << 16
    }

    /// The mailbox registers in `MAILBOX_REGISTERS` order, read right after the doorbell of the
    /// last request was written.
    pub fn doorbell_mailbox(&self) -> [u32; 6] {
        self.doorbell_mailbox
    }

    /// The mailbox registers in `MAILBOX_REGISTERS` order, as they are now.
    pub fn mailbox(&mut self) -> Result<[u32; 6], Error> {
        let mut registers = [0; 6];
        for (value, (_, offset)) in registers.iter_mut().zip(MAILBOX_REGISTERS) {
            *value = word(&mut self.memory, Region::Mailbox, offset)?;
        }
        Ok(registers)
    }

    /// The first four words of transmit element `index`, as the firmware leaves them.
    pub fn tx_element(&mut self, index: u32) -> Result<[u32; 4], Error> {
        let queue = self.tx;
        self.element(queue, index)
    }

    fn element(&mut self, queue: Queue, index: u32) -> Result<[u32; 4], Error> {
        let slot = queue.base + u64::from(index) * queue.elem;
        let mut words = [0; 4];
        for (offset, value) in words.iter_mut().enumerate() {
            *value = word(&mut self.memory, Region::Sram, slot + 4 * offset as u64)?;
        }
        Ok(words)
    }

    /// The receive ring as the firmware leaves it now: both pointers and the first elements of
    /// the ring, in slot order, four words each. A ring longer than `RING_SNAPSHOT_SLOTS` is
    /// cut at that many slots.
    pub fn rx_snapshot(&mut self) -> Result<RxSnapshot, Error> {
        let rx = self.rx;
        let mut snapshot = RxSnapshot {
            front: word(&mut self.memory, Region::Sram, rx.front)?,
            rear: word(&mut self.memory, Region::Sram, rx.rear)?,
            len: rx.len,
            elements: [[0; 4]; RING_SNAPSHOT_SLOTS],
        };
        for index in 0..rx.len.min(RING_SNAPSHOT_SLOTS as u32) {
            snapshot.elements[index as usize] = self.element(rx, index)?;
        }
        Ok(snapshot)
    }

    /// The mailbox interrupt status word. Bit `id` is set when the firmware has posted a reply
    /// for this channel.
    pub fn interrupt_status(&mut self) -> Result<u32, Error> {
        word(&mut self.memory, Region::Mailbox, MAILBOX_INTSR1)
    }

    /// The transmit ring as the firmware leaves it now.
    pub fn tx_ring(&mut self) -> Result<Ring, Error> {
        self.ring(self.tx)
    }

    /// The receive ring as the firmware leaves it now.
    pub fn rx_ring(&mut self) -> Result<Ring, Error> {
        self.ring(self.rx)
    }

    fn ring(&mut self, queue: Queue) -> Result<Ring, Error> {
        Ok(Ring {
            base: queue.base as u32,
            front: word(&mut self.memory, Region::Sram, queue.front)?,
            rear: word(&mut self.memory, Region::Sram, queue.rear)?,
            len: queue.len,
            elem: queue.elem as u32,
        })
    }

    /// Sends one request with the next sequence number and returns the second word of its reply.
    fn exchange(&mut self, [first, second]: [u32; 2]) -> Result<u32, Error> {
        self.discard_queued_replies()?;
        self.seq = if self.seq >= SEQ_LAST {
            1
        } else {
            self.seq + 1
        };
        self.last = None;
        self.push([first | (self.seq << SEQ_SHIFT), second])?;
        self.doorbell_mailbox = self.mailbox()?;
        let reply = self.pop(self.seq)?;
        self.last = Some(reply);
        Ok(reply[1])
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
            u64::from(DOORBELL_OFFSET),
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

    impl Memory for &mut Firmware {
        fn get(&mut self, region: Region, offset: u64) -> Option<u32> {
            (**self).get(region, offset)
        }

        fn put(&mut self, region: Region, offset: u64, value: u32) -> bool {
            (**self).put(region, offset, value)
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
                    if offset == u64::from(DOORBELL_OFFSET) {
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
        assert_eq!(channel.last_reply(), None);
        assert_eq!(channel.read(0, 0x6C), Ok(0x2C));
        assert_eq!(channel.last_reply(), Some([1 << SEQ_SHIFT, 0x2C << 8]));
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

    // The sequence is kept by the transmit queue, so a channel reopened after another owner's
    // requests continues the numbering instead of restarting it at 1.
    #[test]
    fn a_reopened_channel_continues_the_sequence_of_the_transmit_queue() {
        let mut firmware = Firmware::new(volts_selector);
        {
            let mut first = Channel::open(&mut firmware, 2).unwrap_or_else(|_| panic!());
            assert_eq!(first.read(0, 0x6C), Ok(0x2C));
            assert_eq!(first.read(0, 0x74), Ok(0x30));
        }
        let mut second = Channel::open(&mut firmware, 2).unwrap_or_else(|_| panic!());
        assert_eq!(second.read(0, 0x6C), Ok(0x2C));
        assert_eq!(second.last_reply(), Some([3 << SEQ_SHIFT, 0x2C << 8]));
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

    const PLUGIN_TABLE: u64 = 0x800;

    fn firmware_with_one_plugin(fw_name: u32) -> Firmware {
        let mut firmware = Firmware::new(volts_selector);
        firmware.set(FRAMEWORK_OFFSET + FRAMEWORK_PLUGINS, PLUGIN_TABLE as u32);
        firmware.set(FRAMEWORK_OFFSET + FRAMEWORK_PLUGIN_COUNT, 1);
        firmware.set(PLUGIN_TABLE + 44, fw_name);
        firmware
    }

    // A plugin whose name would be read past the SRAM window is refused before the read is made.
    #[test]
    fn a_plugin_name_past_the_sram_window_is_refused() {
        let firmware = firmware_with_one_plugin((SRAM_WINDOW_BYTES - 4) as u32);
        let mut channel = Channel::open(firmware, 2).unwrap_or_else(|_| panic!());
        assert!(matches!(
            channel.plugins(),
            Err(Error::BadTable {
                check: "plugin name past the SRAM window",
                ..
            })
        ));
    }

    // A plugin that names no firmware reports no name, and its zero pointer is never read.
    #[test]
    fn a_plugin_with_no_firmware_name_reports_no_name() {
        let mut channel =
            Channel::open(firmware_with_one_plugin(0), 2).unwrap_or_else(|_| panic!());
        let plugins = channel.plugins().unwrap_or_else(|_| panic!());
        assert_eq!(plugins.count, 1);
        assert_eq!(plugins.entries[0].name, None);
    }

    /// The firmware packs its channel table at the size of `struct ipc_channel`, so a channel
    /// after the first is found at that stride and not at any other.
    #[test]
    fn a_channel_after_the_first_is_found_at_the_table_stride() {
        const FIRMWARE_ENTRY_BYTES: u64 = 72;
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

    /// Words of the first three entries of the S9 channel table as the firmware wrote them, read
    /// from the boot log: ids 0, 1 and 2, 18 words (72 bytes) each.
    const S9_TABLE: [[u32; 18]; 3] = [
        [
            0x0,
            0x1,
            0x10,
            0x1,
            0x8108,
            0x810c,
            0x8110,
            0,
            0,
            0,
            0x8008,
            0x800c,
            0x8010,
            0xf,
            0x10,
            0x1,
            0xa410_0000,
            0x1,
        ],
        [
            0x1,
            0x2,
            0x10,
            0x1,
            0x8248,
            0x824c,
            0x8250,
            0,
            0,
            0,
            0x8208,
            0x820c,
            0x8210,
            0x3,
            0x10,
            0x1,
            0xa410_0000,
            0x1,
        ],
        [
            0x2,
            0x4,
            0x8,
            0x1,
            0x82e8,
            0x82ec,
            0x82f0,
            0,
            0,
            0,
            0x8288,
            0x828c,
            0x8290,
            0x5,
            0x10,
            0x2,
            0xa410_0000,
            0x1,
        ],
    ];
    const S9_CHANNEL_TABLE: u32 = 0x5bfc;

    /// The SRAM and mailbox of the S9 firmware with its real channel table, recording every
    /// mailbox write so a test can see the doorbell.
    struct S9Window {
        sram: Vec<u32>,
        doorbells: Vec<(u64, u32)>,
    }

    impl S9Window {
        fn new() -> Self {
            let mut sram = vec![0u32; 0x3_0000 / 4];
            let framework = (FRAMEWORK_OFFSET / 4) as usize;
            sram[framework + (FRAMEWORK_CHANNELS / 4) as usize] = S9_CHANNEL_TABLE;
            sram[framework + (FRAMEWORK_AP_MAX / 4) as usize] = 13;
            for (index, entry) in S9_TABLE.iter().enumerate() {
                let base = (S9_CHANNEL_TABLE as usize / 4) + index * (ENTRY_BYTES as usize / 4);
                sram[base..base + entry.len()].copy_from_slice(entry);
            }
            Self {
                sram,
                doorbells: Vec::new(),
            }
        }

        fn word(&self, offset: u64) -> u32 {
            self.sram[(offset / 4) as usize]
        }
    }

    impl Memory for &mut S9Window {
        fn get(&mut self, region: Region, offset: u64) -> Option<u32> {
            match region {
                Region::Sram => Some(self.word(offset)),
                Region::Mailbox => Some(0),
            }
        }

        fn put(&mut self, region: Region, offset: u64, value: u32) -> bool {
            match region {
                Region::Sram => {
                    self.sram[(offset / 4) as usize] = value;
                }
                Region::Mailbox => self.doorbells.push((offset, value)),
            }
            true
        }
    }

    // A request is one 16-byte element at the transmit base, written before the transmit front
    // moves past it and the doorbell is rung, with the sequence in the first word and the rest
    // zero. A firmware that answers nothing leaves the request timed out, with no reply taken.
    #[test]
    fn a_read_request_is_written_where_the_stock_layout_puts_it() {
        let mut window = S9Window::new();
        let mut channel = Channel::open(&mut window, 2).unwrap_or_else(|_| panic!());
        assert_eq!(
            channel
                .tx_ring()
                .map(|ring| (ring.base, ring.len, ring.elem)),
            Ok((0x82f0, 5, 16))
        );
        assert_eq!(
            channel
                .rx_ring()
                .map(|ring| (ring.base, ring.len, ring.elem)),
            Ok((0x8290, 5, 16))
        );
        assert_eq!(channel.read(0, 0x6C), Err(Error::Timeout));
        assert_eq!(channel.last_reply(), None);
        assert_eq!(window.word(0x82f0), (1 << SEQ_SHIFT) | 0x6C);
        assert_eq!(window.word(0x82f4), 0);
        assert_eq!(window.word(0x82f8), 0);
        assert_eq!(window.word(0x82fc), 0);
        assert_eq!(
            window.word(0x82ec),
            1,
            "transmit front moved past the request"
        );
        assert_eq!(
            window.word(0x82e8),
            0,
            "transmit rear is the firmware's to move"
        );
        assert_eq!(
            window.doorbells,
            vec![(u64::from(DOORBELL_OFFSET), 1 << 18)]
        );
    }
}
