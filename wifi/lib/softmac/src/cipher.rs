use ieee80211::header::{FLAG_FROM_DS, FLAG_PROTECTED, FLAG_TO_DS};
use wifiport::message::{FRAME_MAX, InstallKey, KEY_BYTES, KeyKind, Refusal};
use wland::bip;
use wland::ccmp::Ccmp;

pub const GROUP_SLOTS: usize = 4;
const MAC_HEADER: usize = 24;
const ADDRESS_4: usize = 6;
const QOS_CONTROL: usize = 2;
const FC_QOS: u8 = 0x80;
const FC_TYPE_MASK: u8 = 0x0c;
const FC_TYPE_DATA: u8 = 0x08;
const KEY_ID_SHIFT: u8 = 6;
const KEY_ID_MASK: u8 = 0xc0;
const CCMP_KEY_ID_BYTE: usize = 3;
const CCMP_HEADER: usize = 8;
const CCMP_EXT_IV: u8 = 0x20;
const PN_LIMIT: u64 = 1 << 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cipher {
    Software,
    Hardware,
    Firmware,
}

impl Cipher {
    pub const fn in_radio(self) -> bool {
        matches!(self, Self::Hardware | Self::Firmware)
    }
}

struct Pairwise {
    transmit: Ccmp,
    receive: Ccmp,
}

struct Integrity {
    key: [u8; KEY_BYTES],
    last_ipn: u64,
}

pub struct Keys {
    cipher: Cipher,
    pairwise: Option<Pairwise>,
    hardware_pn: Option<u64>,
    group: [Option<Ccmp>; GROUP_SLOTS],
    integrity: Option<Integrity>,
    scratch: [u8; FRAME_MAX],
}

impl Keys {
    pub const fn new(cipher: Cipher) -> Self {
        Self {
            cipher,
            pairwise: None,
            hardware_pn: None,
            group: [const { None }; GROUP_SLOTS],
            integrity: None,
            scratch: [0; FRAME_MAX],
        }
    }

    pub const fn pmf_active(&self) -> bool {
        self.integrity.is_some()
    }

    pub const fn has_pairwise(&self) -> bool {
        self.pairwise.is_some() || self.hardware_pn.is_some()
    }

    pub fn install(&mut self, key: &InstallKey) -> Result<(), Refusal> {
        match key.kind {
            KeyKind::Pairwise => match self.cipher {
                Cipher::Software => {
                    self.pairwise = Some(Pairwise {
                        transmit: Ccmp::new(key.key),
                        receive: Ccmp::new(key.key),
                    });
                }
                Cipher::Hardware | Cipher::Firmware => self.hardware_pn = Some(1),
            },
            KeyKind::Group => {
                let slot = self
                    .group
                    .get_mut(usize::from(key.index))
                    .ok_or(Refusal::NoKeySlot)?;
                *slot = (self.cipher == Cipher::Software).then(|| Ccmp::new(key.key));
            }
            KeyKind::Integrity => {
                self.integrity = Some(Integrity {
                    key: key.key,
                    last_ipn: 0,
                });
            }
        }
        Ok(())
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.cipher);
    }

    pub fn seal(&mut self, frame: &[u8], out: &mut [u8]) -> Option<usize> {
        if let Some(pairwise) = self.pairwise.as_mut() {
            return pairwise.transmit.encrypt(frame, out).ok();
        }
        let pn = self.hardware_pn.as_mut().filter(|pn| **pn < PN_LIMIT)?;
        if self.cipher == Cipher::Firmware {
            let target = out.get_mut(..frame.len())?;
            target.copy_from_slice(frame);
            target[1] |= FLAG_PROTECTED;
            return Some(frame.len());
        }
        let header = header_length(frame)?;
        let total = frame.len() + CCMP_HEADER;
        let target = out.get_mut(..total)?;
        target[..header].copy_from_slice(frame.get(..header)?);
        target[1] |= FLAG_PROTECTED;
        let [pn0, pn1, pn2, pn3, pn4, pn5, ..] = pn.to_le_bytes();
        target[header..header + CCMP_HEADER].copy_from_slice(&[
            pn0,
            pn1,
            0,
            CCMP_EXT_IV,
            pn2,
            pn3,
            pn4,
            pn5,
        ]);
        target[header + CCMP_HEADER..].copy_from_slice(&frame[header..]);
        *pn += 1;
        Some(total)
    }

    pub fn open(&mut self, frame: &[u8], out: &mut [u8]) -> Option<usize> {
        let [fc0, ..] = *frame else {
            return None;
        };
        let group = frame.get(4)? & 1 != 0;
        if fc0 & FC_TYPE_MASK != FC_TYPE_DATA || !group {
            return self.pairwise.as_mut()?.receive.decrypt(frame, out).ok();
        }
        let header = header_length(frame)?;
        let key_id = frame.get(header + CCMP_KEY_ID_BYTE)? >> KEY_ID_SHIFT;
        let cipher = self.group.get_mut(usize::from(key_id))?.as_mut()?;
        let copy = self.scratch.get_mut(..frame.len())?;
        copy.copy_from_slice(frame);
        copy[header + CCMP_KEY_ID_BYTE] &= !KEY_ID_MASK;
        cipher.decrypt(copy, out).ok()
    }

    pub fn verify_broadcast(&mut self, frame: &[u8]) -> Option<usize> {
        let integrity = self.integrity.as_mut()?;
        let verified = bip::verify(frame, &integrity.key, integrity.last_ipn).ok()?;
        integrity.last_ipn = verified.ipn;
        frame.len().checked_sub(bip::MMIE_BYTES)
    }
}

fn header_length(frame: &[u8]) -> Option<usize> {
    let [fc0, fc1, ..] = *frame else {
        return None;
    };
    let four_address = fc1 & (FLAG_TO_DS | FLAG_FROM_DS) == FLAG_TO_DS | FLAG_FROM_DS;
    let address = if four_address { ADDRESS_4 } else { 0 };
    let qos = if fc0 & FC_QOS != 0 { QOS_CONTROL } else { 0 };
    Some(MAC_HEADER + address + qos)
}
