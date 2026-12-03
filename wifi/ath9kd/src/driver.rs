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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{opened, ready_device};
    use crate::radio::Received as Reception;
    use crate::rx::Status;
    use softmac::air::Air;
    use softmac::session::Received;
    use std::vec::Vec;
    use wifiport::message::{Bind, InstallKey, KeyKind, Refusal};

    const BSSID: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const KEY_TYPE_AT: usize = 20;
    const KEY_INDEX_AT: usize = 21;
    const KEY_CACHE_TYPE: u32 = 0x8800 + 4 * 32 + 20;

    fn data_frame(protected: bool) -> Vec<u8> {
        let mut frame = Vec::from([0x08, if protected { 0x42 } else { 0x02 }, 0, 0]);
        frame.extend_from_slice(&BSSID);
        frame.extend_from_slice(&[2, 0, 0, 0, 0, 2]);
        frame.extend_from_slice(&[2, 0, 0, 0, 0, 9]);
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&[1, 2, 3, 4]);
        frame
    }

    fn pairwise() -> InstallKey {
        InstallKey {
            kind: KeyKind::Pairwise,
            index: 0,
            address: BSSID,
            key: [7; 16],
        }
    }

    #[test]
    fn only_channels_the_chip_can_tune_are_accepted() {
        let device = ready_device();
        let mut driver = Driver::new(opened(&device));
        assert!(driver.tune(6));
        assert!(!driver.tune(0));
        assert!(!driver.tune(15));
    }

    #[test]
    fn installing_a_pairwise_key_fills_the_hardware_cache_and_removal_clears_it() {
        let device = ready_device();
        let mut driver = Driver::new(opened(&device));
        assert_eq!(driver.install_key(&pairwise()), Ok(()));
        assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 6);
        driver.remove_keys();
        assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 7);
    }

    #[test]
    fn integrity_key_is_refused_because_it_has_no_hardware_slot() {
        let device = ready_device();
        let mut driver = Driver::new(opened(&device));
        let integrity = InstallKey {
            kind: KeyKind::Integrity,
            ..pairwise()
        };
        assert_eq!(driver.install_key(&integrity), Err(Refusal::NoKeySlot));
    }

    #[test]
    fn protected_frame_goes_out_under_the_pairwise_slot_and_clear_frame_without_a_key() {
        let device = ready_device();
        let mut driver = Driver::new(opened(&device));
        driver
            .bind(&Bind {
                bssid: BSSID,
                aid: 3,
                open: false,
            })
            .expect("bind");
        driver.install_key(&pairwise()).expect("key");
        assert!(driver.transmit(&data_frame(true)));
        assert!(driver.transmit(&data_frame(false)));
        let state = device.state();
        let [protected, clear] = &state.bulk_sent[..] else {
            panic!("two frames expected");
        };
        assert_eq!((protected[KEY_TYPE_AT], protected[KEY_INDEX_AT]), (2, 4));
        assert_eq!((clear[KEY_TYPE_AT], clear[KEY_INDEX_AT]), (0, 0xFF));
    }

    #[test]
    fn unbinding_drops_the_keys_so_later_protected_frames_go_out_in_the_clear() {
        let device = ready_device();
        let mut driver = Driver::new(opened(&device));
        driver
            .bind(&Bind {
                bssid: BSSID,
                aid: 3,
                open: false,
            })
            .expect("bind");
        driver.install_key(&pairwise()).expect("key");
        driver.unbind();
        assert_eq!(device.state().registers[&KEY_CACHE_TYPE], 7);
        assert!(driver.transmit(&data_frame(true)));
        let state = device.state();
        assert_eq!(state.bulk_sent[0][KEY_TYPE_AT], 0);
    }

    #[test]
    fn reception_carries_its_decryption_flag_into_the_session() {
        let frame = data_frame(false);
        let reception = Reception {
            channel: 6,
            status: Status {
                rssi: -40,
                crc_error: false,
                decrypted: true,
                key_error: false,
            },
            frame: &frame,
        };
        let received = Received::from(reception);
        assert_eq!((received.channel, received.rssi), (6, -40));
        assert!(received.decrypted && !received.fcs_error);
        assert_eq!(received.data, frame.as_slice());
    }
}
