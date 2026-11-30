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
