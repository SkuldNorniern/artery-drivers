use crate::channel::Channel;
use crate::keys::Slot;
use crate::radio::{Radio, Received as Reception};
use crate::transport::Transport;
use crate::tx::Key;
use softmac::air::Air;
use softmac::session::Received;
use wifiport::message::{Bind, InstallKey, KeyKind, Refusal};

const RATES: [u8; 8] = [2, 4, 11, 22, 12, 18, 24, 36];
const FLAG_PROTECTED: u8 = 0x40;
const FLAGS_AT: usize = 1;

pub struct Driver<T> {
    pub radio: Radio<T>,
    pub now: u64,
    pairwise: Option<usize>,
}

impl<T> Driver<T> {
    pub const fn new(radio: Radio<T>) -> Self {
        Self {
            radio,
            now: 0,
            pairwise: None,
        }
    }
}

impl<T: Transport> Air for Driver<T> {
    fn tune(&mut self, channel: u8) -> bool {
        Channel::new(channel).is_some_and(|channel| self.radio.tune(channel, self.now).is_ok())
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        let protected = frame
            .get(FLAGS_AT)
            .is_some_and(|flags| flags & FLAG_PROTECTED != 0);
        let key = match self.pairwise {
            Some(index) if protected => Key::Aes(index as u8),
            _ => Key::Clear,
        };
        self.radio.transmit(frame, key).is_ok()
    }

    fn install_key(&mut self, key: &InstallKey) -> Result<(), Refusal> {
        let slot = match key.kind {
            KeyKind::Pairwise => Slot::Pairwise,
            KeyKind::Group => Slot::Group(key.index),
            KeyKind::Integrity => return Err(Refusal::NoKeySlot),
        };
        let index = self
            .radio
            .install_key(slot, &key.key, key.address)
            .map_err(|_| Refusal::NoKeySlot)?;
        if key.kind == KeyKind::Pairwise {
            self.pairwise = Some(index);
        }
        Ok(())
    }

    fn remove_keys(&mut self) {
        let _ = self.radio.remove_keys();
        self.pairwise = None;
    }

    fn bind(&mut self, bind: &Bind) -> Result<(), Refusal> {
        self.radio
            .bind(bind.bssid, bind.aid, &RATES)
            .map_err(|_| Refusal::Busy)
    }

    fn unbind(&mut self) {
        let _ = self.radio.unbind();
        self.pairwise = None;
    }
}

impl<'a> From<Reception<'a>> for Received<'a> {
    fn from(reception: Reception<'a>) -> Self {
        Self {
            data: reception.frame,
            channel: reception.channel,
            rssi: reception.status.rssi,
            fcs_error: reception.status.crc_error,
            decrypted: reception.status.decrypted,
        }
    }
}
