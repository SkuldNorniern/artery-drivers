use usbgrant::bus::{Control, Fault, setup};

const REQUEST_OUT: u8 = 0x40;
const REQUEST_IN: u8 = 0xC0;
const VENDOR_DEVICE_MODE: u8 = 1;
const VENDOR_WRITE: u8 = 2;
const VENDOR_MULTI_READ: u8 = 7;
const VENDOR_WRITE_FCE: u8 = 0x42;
const DEVICE_MODE_RESET: u16 = 1;
const DEVICE_MODE_START: u16 = 0x12;
const VENDOR_ATTEMPTS: u32 = 10;
const VENDOR_RETRY_US: u32 = 5_000;
const POLL_STEP_MS: u32 = 10;
const MICROSECONDS_PER_MILLISECOND: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Usb,
    Timeout(&'static str),
}

pub trait Vendor: Control {
    fn vendor(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        let direction = if request == VENDOR_MULTI_READ {
            REQUEST_IN
        } else {
            REQUEST_OUT
        };
        let packet = setup(direction, request, value, index, data.len() as u16);
        for _ in 0..VENDOR_ATTEMPTS {
            if let Ok(count) = self.control(packet, data) {
                return Ok(count);
            }
            self.pause(VENDOR_RETRY_US);
        }
        Err(Error::Usb)
    }

    fn read(&mut self, address: u32) -> Result<u32, Error> {
        let mut word = [0u8; 4];
        let count = self.vendor(VENDOR_MULTI_READ, 0, address as u16, &mut word)?;
        if count != word.len() {
            return Err(Error::Usb);
        }
        Ok(u32::from_le_bytes(word))
    }

    fn write_halves(&mut self, request: u8, address: u32, value: u32) -> Result<(), Error> {
        let index = address as u16;
        self.vendor(request, value as u16, index, &mut [])?;
        self.vendor(
            request,
            (value >> 16) as u16,
            index.wrapping_add(2),
            &mut [],
        )?;
        Ok(())
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), Error> {
        self.write_halves(VENDOR_WRITE, address, value)
    }

    fn write_fce(&mut self, address: u32, value: u32) -> Result<(), Error> {
        self.write_halves(VENDOR_WRITE_FCE, address, value)
    }

    fn modify(&mut self, address: u32, mask: u32, value: u32) -> Result<u32, Error> {
        let updated = (self.read(address)? & !mask) | value;
        self.write(address, updated)?;
        Ok(updated)
    }

    fn set(&mut self, address: u32, bits: u32) -> Result<u32, Error> {
        self.modify(address, 0, bits)
    }

    fn clear(&mut self, address: u32, bits: u32) -> Result<u32, Error> {
        self.modify(address, bits, 0)
    }

    fn poll(&mut self, address: u32, mask: u32, value: u32, attempts: u32) -> Result<(), Error> {
        for _ in 0..attempts {
            if self.read(address)? & mask == value {
                return Ok(());
            }
        }
        Err(Error::Timeout("register did not settle"))
    }

    fn poll_ms(
        &mut self,
        address: u32,
        mask: u32,
        value: u32,
        timeout_ms: u32,
    ) -> Result<(), Error> {
        for _ in 0..=timeout_ms / POLL_STEP_MS {
            if self.read(address)? & mask == value {
                return Ok(());
            }
            self.pause(POLL_STEP_MS * MICROSECONDS_PER_MILLISECOND);
        }
        Err(Error::Timeout("register did not settle"))
    }

    fn reset_device(&mut self) -> Result<(), Error> {
        self.vendor(VENDOR_DEVICE_MODE, DEVICE_MODE_RESET, 0, &mut [])?;
        Ok(())
    }

    fn start_firmware(&mut self, vector: &mut [u8]) -> Result<(), Error> {
        self.vendor(VENDOR_DEVICE_MODE, DEVICE_MODE_START, 0, vector)?;
        Ok(())
    }
}

impl<T: Control> Vendor for T {}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Usb
    }
}
