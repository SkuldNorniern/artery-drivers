use crate::air::Air;
use crate::cipher::Cipher;
use crate::link::BAND_2GHZ;
use crate::session::{Received, Session, Sink};
use ieee80211::Address;
use wifiport::message::{FrameKind, Message};

pub struct Inbound {
    pub data: Vec<u8>,
    pub channel: u8,
    pub rssi: i8,
    pub fcs_error: bool,
}

pub trait Wire: Air {
    fn take(&mut self) -> Option<Inbound>;
}

pub struct Rig<A> {
    pub session: Session,
    pub air: A,
}

impl<A: Wire> Rig<A> {
    pub const fn new(air: A, address: Address) -> Self {
        Self {
            session: Session::new(address, BAND_2GHZ, Cipher::Software),
            air,
        }
    }

    pub fn air(&mut self) -> &mut A {
        &mut self.air
    }

    pub const fn carrier(&self) -> bool {
        self.session.carrier()
    }

    pub fn deadline(&self) -> Option<u64> {
        self.session.deadline()
    }

    pub fn command(&mut self, sink: &mut impl Sink, message: &Message<'_>, now: u64) {
        self.session.command(&mut self.air, sink, message, now);
    }

    pub fn tick(&mut self, sink: &mut impl Sink, now: u64) {
        self.session.tick(&mut self.air, sink, now);
    }

    pub fn frame(&mut self, sink: &mut impl Sink, kind: FrameKind, data: &[u8]) {
        self.session.frame(&mut self.air, sink, kind, data);
    }

    pub fn ethernet(&mut self, ethernet: &[u8]) {
        self.session.ethernet(&mut self.air, ethernet);
    }

    pub fn pump(&mut self, sink: &mut impl Sink) {
        while let Some(inbound) = self.air.take() {
            self.session.receive(
                sink,
                &Received {
                    data: &inbound.data,
                    channel: inbound.channel,
                    rssi: inbound.rssi,
                    fcs_error: inbound.fcs_error,
                    decrypted: false,
                },
            );
        }
    }
}
