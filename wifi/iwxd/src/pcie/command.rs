use super::boot::{Running, pump};
use super::interrupt::Interrupts;
use super::model::{MAX_CMD_ENTRIES, MAX_TFD_BYTES};
use super::plan::{LARGE_COMMAND_BYTES, Plan};
use super::regs::TX_WRPTR;
use super::rx::{PACKET_MAX, Packet, Rx};
use super::{Error, Hardware};

pub const FIRST_TB_BYTES: usize = 20;
pub const HEADER_BYTES: usize = 8;
const UNSOLICITED: u16 = 0x8000;
const QUEUE_SHIFT: u32 = 8;
const QUEUE_MASK: u16 = 0x1f;
const INDEX_MASK: u16 = 0xff;
const TB_AT: usize = 2;
const TB_BYTES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command<'a> {
    pub group: u8,
    pub opcode: u8,
    pub version: u8,
    pub payload: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Incoming {
    pub ticket: Option<Ticket>,
    pub packet: Packet,
    pub queue: u8,
    pub index: u8,
}

#[derive(Debug)]
pub struct Host {
    plan: Plan,
    rx: Rx,
    interrupts: Interrupts,
    pending: [Option<(u8, u8)>; MAX_CMD_ENTRIES as usize],
    large: Option<u32>,
    write: u32,
    read: u32,
}

impl Host {
    pub fn new(running: Running) -> Self {
        Self {
            plan: running.plan,
            rx: running.rx,
            interrupts: running.interrupts,
            pending: [None; MAX_CMD_ENTRIES as usize],
            large: None,
            write: 0,
            read: 0,
        }
    }

    pub fn payload_max(&self) -> usize {
        LARGE_COMMAND_BYTES as usize + FIRST_TB_BYTES - HEADER_BYTES
    }

    fn small_payload_max(&self) -> usize {
        (self.plan.model.cmd_buffer_bytes as usize).min(MAX_TFD_BYTES) - HEADER_BYTES
    }

    fn entries(&self) -> u32 {
        self.plan.model.cmd_entries
    }

    pub fn in_flight(&self) -> u32 {
        (self.write + self.entries() - self.read) % self.entries()
    }

    pub fn send(&mut self, hw: &mut impl Hardware, command: &Command<'_>) -> Result<Ticket, Error> {
        if command.payload.len() > self.payload_max() {
            return Err(Error::TooLarge);
        }
        if self.in_flight() >= self.entries() - 1 {
            return Err(Error::QueueFull);
        }
        let big = command.payload.len() > self.small_payload_max();
        if big && self.large.is_some() {
            return Err(Error::QueueFull);
        }
        let index = self.write;
        let mut header = [0u8; HEADER_BYTES];
        header[0] = command.opcode;
        header[1] = command.group;
        header[2..4].copy_from_slice(&(index as u16).to_le_bytes());
        header[4..6].copy_from_slice(&(command.payload.len() as u16).to_le_bytes());
        header[7] = command.version;
        self.place(hw, index, &header, command.payload, big);
        self.pending[index as usize] = Some((command.group, command.opcode));
        self.large = big.then_some(index);
        self.write = (index + 1) % self.entries();
        hw.write32(TX_WRPTR, self.write);
        Ok(Ticket(index as u16))
    }

    fn place(
        &self,
        hw: &mut impl Hardware,
        index: u32,
        header: &[u8; HEADER_BYTES],
        payload: &[u8],
        big: bool,
    ) {
        let in_first = payload.len().min(FIRST_TB_BYTES - HEADER_BYTES);
        let mut head = [0u8; FIRST_TB_BYTES];
        head[..HEADER_BYTES].copy_from_slice(header);
        head[HEADER_BYTES..HEADER_BYTES + in_first].copy_from_slice(&payload[..in_first]);
        let total = HEADER_BYTES + payload.len();
        let stride = self.plan.model.first_tb_stride;
        let cmd_bytes = self.plan.model.cmd_buffer_bytes;
        let first = self.plan.cmd_first.device + u64::from(index * stride);
        self.plan
            .cmd_first
            .write(hw, index * stride, &head[..total.min(FIRST_TB_BYTES)]);
        let mut tfd = [0u8; MAX_TFD_BYTES];
        put_block(&mut tfd, 0, total.min(FIRST_TB_BYTES), first);
        let mut blocks = 1u16;
        if total > FIRST_TB_BYTES {
            let rest = &payload[in_first..];
            let address = if big {
                self.plan.cmd_large.write(hw, 0, rest);
                self.plan.cmd_large.device
            } else {
                let at = index * cmd_bytes + FIRST_TB_BYTES as u32;
                self.plan.cmd_buffers.write(hw, at, rest);
                self.plan.cmd_buffers.device + u64::from(at)
            };
            put_block(&mut tfd, 1, rest.len(), address);
            blocks = 2;
        }
        tfd[..2].copy_from_slice(&blocks.to_le_bytes());
        let tfd_bytes = self.plan.model.tfd_bytes as usize;
        self.plan
            .cmd_ring
            .write(hw, index * self.plan.model.tfd_bytes, &tfd[..tfd_bytes]);
    }

    pub fn idle(&mut self, hw: &mut impl Hardware, deadline_us: u64) -> Result<(), Error> {
        pump(hw, &self.interrupts, deadline_us).map(|_| ())
    }

    pub fn acknowledge(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        if self.interrupts.take(hw).error {
            return Err(Error::Fault);
        }
        Ok(())
    }

    pub fn poll(
        &mut self,
        hw: &mut impl Hardware,
        out: &mut [u8; PACKET_MAX],
    ) -> Result<Option<Incoming>, Error> {
        let Some(packet) = self.rx.poll(hw, out)? else {
            return Ok(None);
        };
        let queue = ((packet.sequence >> QUEUE_SHIFT) & QUEUE_MASK) as u8;
        let index = (packet.sequence & INDEX_MASK) as u8;
        if packet.sequence & UNSOLICITED != 0 || queue != 0 {
            return Ok(Some(Incoming {
                ticket: None,
                packet,
                queue,
                index,
            }));
        }
        let expected = self.pending.get(usize::from(index)).copied().flatten();
        if expected != Some((packet.group, packet.command)) {
            return Err(Error::Mismatch(packet.sequence));
        }
        self.pending[usize::from(index)] = None;
        if self.large == Some(u32::from(index)) {
            self.large = None;
        }
        while self.read != self.write && self.pending[self.read as usize].is_none() {
            self.read = (self.read + 1) % self.entries();
        }
        Ok(Some(Incoming {
            ticket: Some(Ticket(packet.sequence)),
            packet,
            queue,
            index,
        }))
    }

    pub fn call(
        &mut self,
        hw: &mut impl Hardware,
        command: &Command<'_>,
        timeout_us: u32,
        out: &mut [u8; PACKET_MAX],
        mut other: impl FnMut(&Incoming, &[u8]),
    ) -> Result<Packet, Error> {
        let ticket = self.send(hw, command)?;
        let deadline = hw.now_us().ok_or(Error::Clock)? + u64::from(timeout_us);
        loop {
            while let Some(incoming) = self.poll(hw, out)? {
                if incoming.ticket == Some(ticket) {
                    return Ok(incoming.packet);
                }
                other(&incoming, &out[..incoming.packet.bytes]);
            }
            pump(hw, &self.interrupts, deadline)?;
        }
    }
}

fn put_block(tfd: &mut [u8], block: usize, length: usize, address: u64) {
    let at = TB_AT + block * TB_BYTES;
    tfd[at..at + 2].copy_from_slice(&(length as u16).to_le_bytes());
    tfd[at + 2..at + TB_BYTES].copy_from_slice(&address.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Frame, Options};
    use crate::firmware::ucode::Ucode;
    use crate::pcie::boot::start;
    use crate::pcie::dma::Arena;
    use crate::pcie::model::AX210;
    use crate::synthetic;

    const ECHO: u8 = 0x03;
    const TIMEOUT_US: u32 = 100_000;

    fn host(options: Options) -> (Fake, Host) {
        let mut fake = Fake::new(options);
        let mut arena = Arena::new(16 << 20);
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        let running = start(&mut fake, &mut arena, &ucode).unwrap();
        (fake, Host::new(running))
    }

    fn echo(payload: &[u8]) -> Command<'_> {
        Command {
            group: 0,
            opcode: ECHO,
            version: 2,
            payload,
        }
    }

    fn ignore(_: &Incoming, _: &[u8]) {}

    fn next_incoming(fake: &mut Fake, host: &mut Host, out: &mut [u8; PACKET_MAX]) -> Incoming {
        loop {
            if let Some(incoming) = host.poll(fake, out).unwrap() {
                return incoming;
            }
            fake.wait_for_event();
        }
    }

    #[test]
    fn echo_returns_its_payload_unchanged_and_leaves_nothing_in_flight() {
        let (mut fake, mut host) = host(Options::synthetic());
        let mut out = [0u8; PACKET_MAX];
        let payload: Vec<u8> = (0..30).collect();
        let packet = host
            .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
            .unwrap();
        assert_eq!(&out[..packet.bytes], payload.as_slice());
        assert_eq!(fake.received[0].payload, payload);
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert_eq!(host.in_flight(), 0);
    }

    #[test]
    fn payload_one_byte_past_the_maximum_is_refused_as_too_large() {
        let (mut fake, mut host) = host(Options::synthetic());
        let big = vec![0x42u8; host.payload_max() + 1];
        assert_eq!(
            host.send(&mut fake, &echo(&big)).unwrap_err(),
            Error::TooLarge
        );
        let exact = vec![0x42u8; host.payload_max()];
        assert!(host.send(&mut fake, &echo(&exact)).is_ok());
    }

    #[test]
    fn responses_match_the_ticket_each_command_was_sent_under() {
        let (mut fake, mut host) = host(Options::synthetic());
        let tickets: Vec<_> = (0..5u8)
            .map(|index| host.send(&mut fake, &echo(&[index; 3])).unwrap())
            .collect();
        assert_eq!(host.in_flight(), 5);
        let mut out = [0u8; PACKET_MAX];
        for (index, ticket) in tickets.iter().enumerate() {
            let incoming = next_incoming(&mut fake, &mut host, &mut out);
            assert_eq!(incoming.ticket, Some(*ticket));
            assert_eq!(&out[..3], &[index as u8; 3]);
        }
        assert_eq!(host.in_flight(), 0);
    }

    #[test]
    fn ring_wrap_keeps_every_command_and_reply() {
        let (mut fake, mut host) = host(Options::synthetic());
        let mut out = [0u8; PACKET_MAX];
        for round in 0..(AX210.cmd_entries * 3 + 5) {
            let payload = round.to_le_bytes();
            let packet = host
                .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
                .unwrap();
            assert_eq!(&out[..packet.bytes], &payload);
        }
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert_eq!(fake.received.len() as u32, AX210.cmd_entries * 3 + 5);
    }

    #[test]
    fn full_command_queue_refuses_a_send_instead_of_overwriting() {
        let options = Options {
            silent_commands: true,
            ..Options::synthetic()
        };
        let (mut fake, mut host) = host(options);
        for _ in 0..AX210.cmd_entries - 1 {
            host.send(&mut fake, &echo(&[1])).unwrap();
        }
        assert_eq!(
            host.send(&mut fake, &echo(&[1])).unwrap_err(),
            Error::QueueFull
        );
    }

    #[test]
    fn silent_device_times_out_and_the_slot_stays_occupied() {
        let options = Options {
            silent_commands: true,
            ..Options::synthetic()
        };
        let (mut fake, mut host) = host(options);
        let mut out = [0u8; PACKET_MAX];
        let result = host.call(&mut fake, &echo(&[1]), 50_000, &mut out, ignore);
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert_eq!(host.in_flight(), 1);
    }

    #[test]
    fn notification_ahead_of_the_response_reaches_the_handler() {
        let options = Options {
            notify_before_response: Some(Frame {
                group: 5,
                command: 0x22,
                sequence: 0x8000,
                payload: vec![9, 9],
            }),
            ..Options::synthetic()
        };
        let (mut fake, mut host) = host(options);
        let mut out = [0u8; PACKET_MAX];
        let mut seen = Vec::new();
        let packet = host
            .call(
                &mut fake,
                &echo(&[4]),
                TIMEOUT_US,
                &mut out,
                |incoming, data| {
                    seen.push((
                        incoming.packet.group,
                        incoming.packet.command,
                        data.to_vec(),
                    ));
                },
            )
            .unwrap();
        assert_eq!(&out[..packet.bytes], &[4]);
        assert_eq!(seen, vec![(5, 0x22, vec![9, 9])]);
    }

    #[test]
    fn response_for_a_sequence_never_sent_is_a_mismatch() {
        let (mut fake, mut host) = host(Options::synthetic());
        fake.push_notification(Frame {
            group: 0,
            command: ECHO,
            sequence: 5,
            payload: vec![],
        });
        let mut out = [0u8; PACKET_MAX];
        let result = host.call(&mut fake, &echo(&[1]), TIMEOUT_US, &mut out, ignore);
        assert_eq!(result.unwrap_err(), Error::Mismatch(5));
    }

    #[test]
    fn command_larger_than_the_first_block_is_delivered_whole() {
        let (mut fake, mut host) = host(Options::synthetic());
        let mut out = [0u8; PACKET_MAX];
        let payload: Vec<u8> = (0..1940u32).map(|at| at as u8).collect();
        let packet = host
            .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
            .unwrap();
        assert_eq!(&out[..packet.bytes], payload.as_slice());
        assert_eq!(fake.received[0].payload, payload);
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    }

    #[test]
    fn oversized_command_holds_the_queue_until_its_reply_arrives() {
        let options = Options {
            silent_commands: true,
            ..Options::synthetic()
        };
        let (mut fake, mut host) = host(options);
        let big = vec![3u8; 1000];
        host.send(&mut fake, &echo(&big)).unwrap();
        assert_eq!(
            host.send(&mut fake, &echo(&big)).unwrap_err(),
            Error::QueueFull
        );
        assert!(host.send(&mut fake, &echo(&[1])).is_ok());
    }

    #[test]
    fn reply_with_no_pending_ticket_carries_no_ticket() {
        let (mut fake, mut host) = host(Options::synthetic());
        fake.push_notification(Frame {
            group: 0,
            command: 0x1c,
            sequence: (1 << 8) | 5,
            payload: vec![0; 8],
        });
        let mut out = [0u8; PACKET_MAX];
        let incoming = next_incoming(&mut fake, &mut host, &mut out);
        assert_eq!(incoming.ticket, None);
    }
}
