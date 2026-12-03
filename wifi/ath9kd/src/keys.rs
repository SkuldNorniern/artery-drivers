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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;
    use crate::fixtures::connected;

    const KEY: [u8; 16] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E,
        0x0F,
    ];
    const PEER: [u8; 6] = [0x02, 0, 0, 0, 0, 7];

    #[test]
    fn pairwise_key_bytes_read_back_from_the_five_cache_words_in_order() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        let index = cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("install");
        let state = device.state();
        let base = 0x8800 + 32 * index as u32;
        let words = [0, 4, 8, 12, 16].map(|offset| state.registers[&(base + offset)]);
        let read_back: Vec<u8> = words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .enumerate()
            .filter(|(at, _)| !matches!(at, 6 | 7 | 14 | 15))
            .map(|(_, byte)| byte)
            .collect();
        assert_eq!(read_back, KEY);
    }

    #[test]
    fn group_key_takes_its_key_id_as_the_slot_and_does_not_count_as_pairwise() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        let index = cache
            .install(&mut wmi, Slot::Group(2), &KEY, [0x01, 0, 0x5E, 0, 0, 1])
            .expect("install");
        assert_eq!(index, 2);
        assert!(!cache.has_pairwise());
    }

    #[test]
    fn group_key_id_outside_the_four_wep_slots_is_refused() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        assert_eq!(
            cache.install(&mut wmi, Slot::Group(4), &KEY, PEER),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn removing_a_pairwise_key_frees_its_slot_for_the_next_install() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        let first = cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("first");
        let second = cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("second");
        assert_eq!((first, second), (4, 5));
        cache.remove(&mut wmi, first).expect("remove");
        let again = cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("again");
        assert_eq!(again, 4);
    }

    #[test]
    fn removing_a_key_clears_its_words_and_marks_the_entry_clear() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        let index = cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("install");
        cache.remove(&mut wmi, index).expect("remove");
        let state = device.state();
        let base = 0x8800 + 32 * index as u32;
        assert_eq!(state.registers[&base], 0);
        assert_eq!(state.registers[&(base + 28)], 0);
        assert_eq!(state.registers[&(base + 20)], 7);
        assert!(!cache.has_pairwise());
    }

    #[test]
    fn clear_removes_every_installed_key() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        cache
            .install(&mut wmi, Slot::Pairwise, &KEY, PEER)
            .expect("pairwise");
        cache
            .install(&mut wmi, Slot::Group(1), &KEY, PEER)
            .expect("group");
        cache.clear(&mut wmi).expect("clear");
        let state = device.state();
        assert_eq!(state.registers[&(0x8800 + 32 * 4 + 20)], 7);
        assert_eq!(state.registers[&(0x8800 + 32 + 20)], 7);
    }

    #[test]
    fn removing_a_slot_past_the_table_is_refused() {
        let device = Device::new();
        let mut wmi = connected(&device);
        let mut cache = KeyCache::new();
        assert_eq!(cache.remove(&mut wmi, 64), Err(Error::Malformed));
    }
}
