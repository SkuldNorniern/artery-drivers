use usbgrant::bus::{Control, Fault, setup};

const REQUEST_REGISTER: u8 = 0x05;
const VENDOR_READ: u8 = 0xC0;
const VENDOR_WRITE: u8 = 0x40;
pub const BLOCK_BYTES: usize = 196;

pub struct Registers<B> {
    pub bus: B,
}

impl<B: Control> Registers<B> {
    pub const fn new(bus: B) -> Self {
        Self { bus }
    }

    pub fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Fault> {
        let request = setup(VENDOR_READ, REQUEST_REGISTER, address, 0, out.len() as u16);
        match self.bus.control(request, out) {
            Ok(count) if count == out.len() => Ok(()),
            _ => Err(Fault::Stalled),
        }
    }

    pub fn write(&mut self, address: u16, bytes: &[u8]) -> Result<(), Fault> {
        let mut block = [0u8; BLOCK_BYTES];
        let Some(copy) = block.get_mut(..bytes.len()) else {
            return Err(Fault::Stalled);
        };
        copy.copy_from_slice(bytes);
        let request = setup(
            VENDOR_WRITE,
            REQUEST_REGISTER,
            address,
            0,
            bytes.len() as u16,
        );
        self.bus.control(request, copy).map(drop)
    }

    pub fn get(&mut self, address: u16, width: usize) -> Result<u32, Fault> {
        let mut bytes = [0u8; 4];
        self.read(address, bytes.get_mut(..width).ok_or(Fault::Stalled)?)?;
        Ok(u32::from_le_bytes(bytes))
    }

    pub fn put(&mut self, address: u16, width: usize, value: u32) -> Result<(), Fault> {
        self.write(
            address,
            value.to_le_bytes().get(..width).ok_or(Fault::Stalled)?,
        )
    }

    pub fn update(
        &mut self,
        address: u16,
        width: usize,
        clear: u32,
        set: u32,
    ) -> Result<(), Fault> {
        let value = self.get(address, width)?;
        self.put(address, width, value & !clear | set)
    }

    pub fn poll(
        &mut self,
        address: u16,
        width: usize,
        (mask, expected): (u32, u32),
        tries: u32,
    ) -> Result<bool, Fault> {
        for _ in 0..tries {
            if self.get(address, width)? & mask == expected {
                return Ok(true);
            }
            self.bus.pause(1000);
        }
        Ok(false)
    }
}
