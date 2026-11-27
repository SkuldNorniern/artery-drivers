use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub const SLOTS: usize = 64;
pub const GROUP_SLOTS: usize = 4;
const TABLE: u32 = 0x8800;
const ENTRY_BYTES: u32 = 32;
const TYPE_OFFSET: u32 = 20;
const MAC_LOW_OFFSET: u32 = 24;
const MAC_HIGH_OFFSET: u32 = 28;
const TYPE_CCM: u32 = 6;
const TYPE_CLEAR: u32 = 7;
const UNICAST: u32 = 0x8000;
pub const CCMP_KEY_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Pairwise,
    Group(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCache {
    used: u64,
}

fn entry(index: usize) -> u32 {
    TABLE + ENTRY_BYTES * index as u32
}

impl KeyCache {
    pub const fn new() -> Self {
        Self { used: 0 }
    }

    pub fn install<T: Transport>(
        &mut self,
        wmi: &mut Wmi<T>,
        slot: Slot,
        key: &[u8; CCMP_KEY_BYTES],
        peer: [u8; 6],
    ) -> Result<usize, Error> {
        let index = match slot {
            Slot::Group(index) if usize::from(index) < GROUP_SLOTS => usize::from(index),
            Slot::Group(_) => return Err(Error::Malformed),
            Slot::Pairwise => (GROUP_SLOTS..SLOTS)
                .find(|candidate| self.used & 1 << candidate == 0)
                .ok_or(Error::TooLong)?,
        };
        let base = entry(index);
        let le32 = |at: usize| u32::from_le_bytes([key[at], key[at + 1], key[at + 2], key[at + 3]]);
        let le16 = |at: usize| u32::from(u16::from_le_bytes([key[at], key[at + 1]]));
        let low = u32::from_le_bytes([peer[0], peer[1], peer[2], peer[3]]);
        let high = u32::from(u16::from_le_bytes([peer[4], peer[5]]));
        let unicast = if peer[0] & 1 == 0 { UNICAST } else { 0 };
        wmi.write([
            Write {
                address: base,
                value: le32(0),
            },
            Write {
                address: base + 4,
                value: le16(4),
            },
            Write {
                address: base + 8,
                value: le32(6),
            },
            Write {
                address: base + 12,
                value: le16(10),
            },
            Write {
                address: base + 16,
                value: le32(12),
            },
            Write {
                address: base + TYPE_OFFSET,
                value: TYPE_CCM,
            },
            Write {
                address: base + MAC_LOW_OFFSET,
                value: low >> 1 | (high & 1) << 31,
            },
            Write {
                address: base + MAC_HIGH_OFFSET,
                value: high >> 1 | unicast,
            },
        ])?;
        self.used |= 1 << index;
        Ok(index)
    }

    pub fn remove<T: Transport>(&mut self, wmi: &mut Wmi<T>, index: usize) -> Result<(), Error> {
        if index >= SLOTS {
            return Err(Error::Malformed);
        }
        let base = entry(index);
        wmi.write(
            [0, 4, 8, 12, 16, MAC_LOW_OFFSET, MAC_HIGH_OFFSET]
                .into_iter()
                .map(|offset| Write {
                    address: base + offset,
                    value: 0,
                })
                .chain([Write {
                    address: base + TYPE_OFFSET,
                    value: TYPE_CLEAR,
                }]),
        )?;
        self.used &= !(1 << index);
        Ok(())
    }

    pub fn clear<T: Transport>(&mut self, wmi: &mut Wmi<T>) -> Result<(), Error> {
        for index in 0..SLOTS {
            if self.used & 1 << index != 0 {
                self.remove(wmi, index)?;
            }
        }
        Ok(())
    }

    pub const fn has_pairwise(&self) -> bool {
        self.used >> GROUP_SLOTS != 0
    }
}

impl Default for KeyCache {
    fn default() -> Self {
        Self::new()
    }
}
