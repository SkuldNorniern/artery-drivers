pub trait Device {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
    fn write8(&mut self, offset: u32, value: u8);
    fn config_read(&mut self, offset: u16, width: u8) -> u32;
    fn config_write(&mut self, offset: u16, width: u8, value: u32);
    fn delay_us(&mut self, micros: u32);
    fn now_us(&mut self) -> u64;
    fn wait_interrupt(&mut self, micros: u32) -> bool;
    fn acknowledge_interrupt(&mut self);
}

const POLL_STEP_US: u32 = 10;

pub fn poll(device: &mut impl Device, offset: u32, mask: u32, value: u32, micros: u32) -> bool {
    let mut waited = 0;
    loop {
        if device.read32(offset) & mask == value {
            return true;
        }
        if waited >= micros {
            return false;
        }
        device.delay_us(POLL_STEP_US);
        waited += POLL_STEP_US;
    }
}

pub fn set_bits(device: &mut impl Device, offset: u32, bits: u32) {
    let value = device.read32(offset);
    device.write32(offset, value | bits);
}

pub fn clear_bits(device: &mut impl Device, offset: u32, bits: u32) {
    let value = device.read32(offset);
    device.write32(offset, value & !bits);
}

pub fn write64(device: &mut impl Device, offset: u32, value: u64) {
    device.write32(offset, value as u32);
    device.write32(offset + 4, (value >> 32) as u32);
}
