use crate::transport::{Fault, Transport};
use hciport::message::{Kind, PACKET_MAX};

pub const POLL_MS: u32 = 1;

pub trait Host {
    fn next(&mut self, packet: &mut [u8; PACKET_MAX]) -> Option<(Kind, usize)>;
    fn send(&mut self, kind: Kind, packet: &[u8]) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Transport(Fault),
    Host,
}

pub fn pump<T: Transport, H: Host>(transport: &mut T, host: &mut H) -> Result<(), Stop> {
    let mut packet = [0u8; PACKET_MAX];
    while let Some((kind, length)) = host.next(&mut packet) {
        let sent = match kind {
            Kind::Command => transport.send_command(&packet[..length]),
            Kind::Acl => transport.send_acl(&packet[..length]),
            Kind::Event => Ok(()),
        };
        sent.map_err(Stop::Transport)?;
    }
    let received = transport.receive_event(&mut packet, POLL_MS);
    relay(Kind::Event, received, &packet, host)?;
    let received = transport.receive_acl(&mut packet, POLL_MS);
    relay(Kind::Acl, received, &packet, host)
}

fn relay<H: Host>(
    kind: Kind,
    received: Result<usize, Fault>,
    packet: &[u8],
    host: &mut H,
) -> Result<(), Stop> {
    match received {
        Ok(length) if host.send(kind, &packet[..length]) => Ok(()),
        Ok(_) => Err(Stop::Host),
        Err(Fault::Timeout) => Ok(()),
        Err(fault) => Err(Stop::Transport(fault)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESET: [u8; 3] = [0x03, 0x0C, 0x00];
    const RESET_DONE: [u8; 6] = [0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00];
    const ACL_OUT: [u8; 5] = [0x01, 0x20, 0x02, 0x00, 0x00];
    const ACL_IN: [u8; 5] = [0x41, 0x20, 0x02, 0x00, 0x00];
    const LANE: usize = 4;

    #[derive(Clone, Copy)]
    struct Packet {
        kind: Kind,
        bytes: [u8; PACKET_MAX],
        length: usize,
    }

    impl Packet {
        const EMPTY: Self = Self {
            kind: Kind::Command,
            bytes: [0; PACKET_MAX],
            length: 0,
        };

        fn new(kind: Kind, data: &[u8]) -> Self {
            let mut bytes = [0u8; PACKET_MAX];
            bytes[..data.len()].copy_from_slice(data);
            Self {
                kind,
                bytes,
                length: data.len(),
            }
        }

        fn data(&self) -> &[u8] {
            &self.bytes[..self.length]
        }
    }

    #[derive(Clone, Copy)]
    struct Lane {
        items: [Packet; LANE],
        head: usize,
        tail: usize,
    }

    impl Lane {
        const fn new() -> Self {
            Self {
                items: [Packet::EMPTY; LANE],
                head: 0,
                tail: 0,
            }
        }

        fn push(&mut self, packet: Packet) {
            self.items[self.tail] = packet;
            self.tail += 1;
        }

        fn pop(&mut self) -> Option<Packet> {
            if self.head == self.tail {
                return None;
            }
            self.head += 1;
            Some(self.items[self.head - 1])
        }

        fn len(&self) -> usize {
            self.tail
        }

        fn get(&self, index: usize) -> &Packet {
            &self.items[index]
        }
    }

    struct Controller {
        commands: Lane,
        acl_out: Lane,
        events: Lane,
        acl_in: Lane,
        command_fault: Option<Fault>,
        event_fault: Option<Fault>,
    }

    impl Controller {
        fn new() -> Self {
            Self {
                commands: Lane::new(),
                acl_out: Lane::new(),
                events: Lane::new(),
                acl_in: Lane::new(),
                command_fault: None,
                event_fault: None,
            }
        }
    }

    fn copy_out(packet: Option<Packet>, out: &mut [u8]) -> Option<Result<usize, Fault>> {
        let packet = packet?;
        out[..packet.length].copy_from_slice(packet.data());
        Some(Ok(packet.length))
    }

    impl Transport for Controller {
        fn now_ms(&mut self) -> u64 {
            0
        }

        fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
            if let Some(fault) = self.command_fault {
                return Err(fault);
            }
            self.commands.push(Packet::new(Kind::Command, packet));
            Ok(())
        }

        fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
            if let Some(fault) = self.event_fault {
                return Err(fault);
            }
            copy_out(self.events.pop(), out).unwrap_or(Err(Fault::Timeout))
        }

        fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault> {
            self.acl_out.push(Packet::new(Kind::Acl, packet));
            Ok(())
        }

        fn receive_acl(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
            copy_out(self.acl_in.pop(), out).unwrap_or(Err(Fault::Timeout))
        }

        fn pause(&mut self, _: u32) {}
    }

    struct Session {
        inbound: Lane,
        outbound: Lane,
        refuse: bool,
    }

    impl Session {
        fn new() -> Self {
            Self {
                inbound: Lane::new(),
                outbound: Lane::new(),
                refuse: false,
            }
        }
    }

    impl Host for Session {
        fn next(&mut self, packet: &mut [u8; PACKET_MAX]) -> Option<(Kind, usize)> {
            let received = self.inbound.pop()?;
            packet[..received.length].copy_from_slice(received.data());
            Some((received.kind, received.length))
        }

        fn send(&mut self, kind: Kind, packet: &[u8]) -> bool {
            if self.refuse {
                return false;
            }
            self.outbound.push(Packet::new(kind, packet));
            true
        }
    }

    #[test]
    fn host_command_reaches_controller_and_completion_returns_to_host() {
        let mut controller = Controller::new();
        controller
            .events
            .push(Packet::new(Kind::Event, &RESET_DONE));
        let mut session = Session::new();
        session.inbound.push(Packet::new(Kind::Command, &RESET));
        assert_eq!(pump(&mut controller, &mut session), Ok(()));
        assert_eq!(controller.commands.len(), 1);
        assert_eq!(controller.commands.get(0).data(), &RESET);
        assert_eq!(session.outbound.len(), 1);
        let reply = session.outbound.get(0);
        assert!(reply.kind == Kind::Event && reply.data() == RESET_DONE);
    }

    #[test]
    fn host_commands_keep_send_order() {
        let mut controller = Controller::new();
        let mut session = Session::new();
        session.inbound.push(Packet::new(Kind::Command, &RESET));
        session
            .inbound
            .push(Packet::new(Kind::Command, &[0x01, 0x10, 0x00]));
        assert_eq!(pump(&mut controller, &mut session), Ok(()));
        assert_eq!(controller.commands.len(), 2);
        assert_eq!(controller.commands.get(0).data(), &RESET);
        assert_eq!(controller.commands.get(1).data(), &[0x01, 0x10, 0x00]);
    }

    #[test]
    fn acl_kind_is_kept_in_both_directions() {
        let mut controller = Controller::new();
        controller.acl_in.push(Packet::new(Kind::Acl, &ACL_IN));
        let mut session = Session::new();
        session.inbound.push(Packet::new(Kind::Acl, &ACL_OUT));
        assert_eq!(pump(&mut controller, &mut session), Ok(()));
        assert_eq!(controller.acl_out.len(), 1);
        assert_eq!(controller.acl_out.get(0).kind, Kind::Acl);
        assert_eq!(controller.acl_out.get(0).data(), &ACL_OUT);
        assert_eq!(session.outbound.len(), 1);
        let reply = session.outbound.get(0);
        assert!(reply.kind == Kind::Acl && reply.data() == ACL_IN);
    }

    #[test]
    fn receive_timeout_relays_nothing_to_host() {
        let mut controller = Controller::new();
        let mut session = Session::new();
        assert_eq!(pump(&mut controller, &mut session), Ok(()));
        assert_eq!(session.outbound.len(), 0);
        assert_eq!(controller.commands.len(), 0);
    }

    #[test]
    fn host_events_are_not_forwarded_to_controller() {
        let mut controller = Controller::new();
        let mut session = Session::new();
        session.inbound.push(Packet::new(Kind::Event, &RESET_DONE));
        assert_eq!(pump(&mut controller, &mut session), Ok(()));
        assert_eq!(controller.commands.len(), 0);
        assert_eq!(controller.acl_out.len(), 0);
    }

    #[test]
    fn receive_disconnect_stops_session_with_that_fault() {
        let mut controller = Controller::new();
        controller.event_fault = Some(Fault::Disconnected);
        let mut session = Session::new();
        assert_eq!(
            pump(&mut controller, &mut session),
            Err(Stop::Transport(Fault::Disconnected))
        );
    }

    #[test]
    fn send_stall_stops_session_with_that_fault() {
        let mut controller = Controller::new();
        controller.command_fault = Some(Fault::Stalled);
        let mut session = Session::new();
        session.inbound.push(Packet::new(Kind::Command, &RESET));
        assert_eq!(
            pump(&mut controller, &mut session),
            Err(Stop::Transport(Fault::Stalled))
        );
    }

    #[test]
    fn host_refusing_relayed_packet_stops_session() {
        let mut controller = Controller::new();
        controller
            .events
            .push(Packet::new(Kind::Event, &RESET_DONE));
        let mut session = Session::new();
        session.refuse = true;
        assert_eq!(pump(&mut controller, &mut session), Err(Stop::Host));
    }
}
