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

#[cfg(test)]
mod tests {
    use super::{Error, Vendor};
    use crate::fake::{Event, Scripted};

    #[test]
    fn a_register_read_is_multi_read_request_seven_with_the_address_in_the_index_field() {
        let mut usb = Scripted::default();
        usb.registers.insert(0x1004, 0x7601_0500);
        assert_eq!(usb.read(0x1004), Ok(0x7601_0500));
        assert_eq!(usb.controls(), [[0xC0, 7, 0, 0, 0x04, 0x10, 4, 0]]);
    }

    #[test]
    fn a_32_bit_register_write_is_two_16_bit_vendor_writes_low_half_first() {
        let mut usb = Scripted::default();
        usb.write(0x0404, 0xAABB_CCDD).unwrap();
        assert_eq!(
            usb.controls(),
            [
                [0x40, 2, 0xDD, 0xCC, 0x04, 0x04, 0, 0],
                [0x40, 2, 0xBB, 0xAA, 0x06, 0x04, 0, 0]
            ]
        );
    }

    #[test]
    fn command_engine_writes_use_vendor_request_0x42() {
        let mut usb = Scripted::default();
        usb.write_fce(0x0230, 1).unwrap();
        assert!(usb.controls().iter().all(|setup| setup[1] == 0x42));
    }

    #[test]
    fn a_failing_vendor_request_is_retried_with_a_pause_before_each_retry() {
        let mut usb = Scripted {
            failing_controls: 3,
            ..Scripted::default()
        };
        assert_eq!(usb.read(0), Ok(0));
        assert_eq!(usb.slept_us, 3 * 5_000);
    }

    #[test]
    fn a_vendor_request_that_never_succeeds_gives_up_after_ten_attempts() {
        let mut usb = Scripted {
            failing_controls: 100,
            ..Scripted::default()
        };
        assert_eq!(usb.read(0), Err(Error::Usb));
        assert_eq!(
            usb.events
                .iter()
                .filter(|event| matches!(event, Event::Control(_)))
                .count(),
            10
        );
    }

    #[test]
    fn modify_preserves_the_bits_outside_the_mask() {
        let mut usb = Scripted::default();
        usb.registers.insert(0x0100, 0b1010_1010);
        assert_eq!(
            usb.modify(0x0100, 0b0000_1111, 0b0101_0000),
            Ok(0b1111_0000)
        );
    }

    #[test]
    fn a_poll_that_never_settles_reports_a_timeout_after_its_attempts() {
        let mut usb = Scripted::default();
        assert_eq!(
            usb.poll(0x0100, 1, 1, 4),
            Err(Error::Timeout("register did not settle"))
        );
        assert_eq!(usb.controls().len(), 4);
    }
}
