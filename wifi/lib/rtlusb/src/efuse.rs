use crate::bus::Registers;
use usbgrant::bus::Control;

const SYS_FUNC_EN_HIGH: u16 = 0x0003;
const SYS_CLKR: u16 = 0x0008;
const SYS_CLKR_LOADER: u8 = 1 << 5;
const SYS_CLKR_ANA8M: u8 = 1 << 1;
const EFUSE_CTRL: u16 = 0x0030;
const EFUSE_ACCESS: u16 = 0x00CF;
const EFUSE_UNLOCK: u8 = 0x69;
const EFUSE_LOCK: u8 = 0x00;
const FUNC_LOADER: u32 = 1 << 4;
const FLAG: u32 = 0x80;
const READ_TRIES: u32 = 100;
const EMPTY: u8 = 0xFF;
const EXTENDED: u8 = 0x0F;
const SECTION_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Bus,
    Timeout,
    Layout,
}

fn physical<B: Control>(registers: &mut Registers<B>, address: usize) -> Result<u8, Error> {
    let bus = |_| Error::Bus;
    registers
        .put(EFUSE_CTRL + 1, 1, (address & 0xFF) as u32)
        .map_err(bus)?;
    registers
        .update(EFUSE_CTRL + 2, 1, 0x03, ((address >> 8) & 0x03) as u32)
        .map_err(bus)?;
    registers.update(EFUSE_CTRL + 3, 1, FLAG, 0).map_err(bus)?;
    if !registers
        .poll(EFUSE_CTRL + 3, 1, (FLAG, FLAG), READ_TRIES)
        .map_err(bus)?
    {
        return Err(Error::Timeout);
    }
    Ok(registers.get(EFUSE_CTRL, 1).map_err(bus)? as u8)
}

pub fn decode<const MAP: usize>(
    physical_bytes: usize,
    mut physical: impl FnMut(usize) -> Result<u8, Error>,
) -> Result<[u8; MAP], Error> {
    let mut map = [EMPTY; MAP];
    let mut at = 0usize;
    let mut next = || -> Result<u8, Error> {
        if at >= physical_bytes {
            return Err(Error::Layout);
        }
        let value = physical(at)?;
        at += 1;
        Ok(value)
    };
    loop {
        let header = next()?;
        if header == EMPTY {
            return Ok(map);
        }
        let (section, enable) = if header & 0x1F == EXTENDED {
            let extension = next()?;
            if extension & 0x0F == 0x0F {
                continue;
            }
            (
                usize::from((extension & 0xF0) >> 1 | (header & 0xE0) >> 5),
                extension & 0x0F,
            )
        } else {
            (usize::from(header >> 4), header & 0x0F)
        };
        for word in 0..4 {
            if enable & 1 << word != 0 {
                continue;
            }
            let target = section * SECTION_BYTES + word * 2;
            let (low, high) = (next()?, next()?);
            let slot = map.get_mut(target..target + 2).ok_or(Error::Layout)?;
            slot.copy_from_slice(&[low, high]);
        }
    }
}

pub fn read_map<B: Control, const MAP: usize>(
    registers: &mut Registers<B>,
    physical_bytes: usize,
) -> Result<[u8; MAP], Error> {
    let bus = |_| Error::Bus;
    registers
        .put(EFUSE_ACCESS, 1, u32::from(EFUSE_UNLOCK))
        .map_err(bus)?;
    registers
        .update(SYS_FUNC_EN_HIGH, 1, 0, FUNC_LOADER)
        .map_err(bus)?;
    registers
        .update(SYS_CLKR, 1, 0, u32::from(SYS_CLKR_LOADER | SYS_CLKR_ANA8M))
        .map_err(bus)?;
    let map = decode(physical_bytes, |at| physical(registers, at));
    registers
        .put(EFUSE_ACCESS, 1, u32::from(EFUSE_LOCK))
        .map_err(bus)?;
    map
}

pub fn station_address(map: &[u8], offset: usize) -> Option<[u8; 6]> {
    let address: [u8; 6] = map.get(offset..offset + 6)?.try_into().ok()?;
    let valid = address != [EMPTY; 6] && address != [0; 6] && address[0] & 1 == 0;
    valid.then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Chip;

    const MAP_BYTES: usize = 512;
    const ADDRESS_OFFSET: usize = 0xD7;

    #[test]
    fn efuse_section_past_the_logical_map_is_a_layout_error() {
        let mut chip = Chip::new();
        chip.efuse[..5].copy_from_slice(&[0x0F, 0xF0 | 0x0E, 1, 2, 0xFF]);
        let mut registers = Registers::new(chip);
        assert_eq!(
            read_map::<_, MAP_BYTES>(&mut registers, 256),
            Err(Error::Layout)
        );
    }

    #[test]
    fn efuse_without_an_end_marker_is_a_layout_error() {
        let mut registers = Registers::new(Chip::new());
        registers.bus.efuse = [0x1F; 256];
        assert_eq!(
            read_map::<_, MAP_BYTES>(&mut registers, 256),
            Err(Error::Layout)
        );
    }

    #[test]
    fn a_blank_zero_or_group_address_is_not_a_station_address() {
        let mut map = [0xFFu8; MAP_BYTES];
        assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
        map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].fill(0);
        assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
        map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].copy_from_slice(&[0x03, 1, 2, 3, 4, 5]);
        assert_eq!(station_address(&map, ADDRESS_OFFSET), None);
        map[ADDRESS_OFFSET..ADDRESS_OFFSET + 6].copy_from_slice(&[0x02, 1, 2, 3, 4, 5]);
        assert_eq!(
            station_address(&map, ADDRESS_OFFSET),
            Some([0x02, 1, 2, 3, 4, 5])
        );
    }
}
