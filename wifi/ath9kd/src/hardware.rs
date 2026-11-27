use crate::transport::{Fault, Transport};
use artery_abi::errno as abi_errno;
use artery_abi::usb::{TRANSFER_CONTROL, TRANSFER_INTERRUPT, endpoint_argument};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_USB_TRANSFER, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::{Kernel, kernel as machine};

const CONTROL_OUT_VENDOR_DEVICE: u8 = 0x40;
const ENDPOINT_CONTROL: u8 = 0;
const ENDPOINT_INTERRUPT_OUT: u8 = 0x04;
const ENDPOINT_INTERRUPT_IN: u8 = 0x83;
const BIND_ATTEMPTS: u32 = 600;
const BIND_RETRY_MS: u64 = 100;
const TRANSFER_TIMEOUT_MS: i64 = 5_000;

pub struct Usb {
    kernel: Kernel,
    interface: CapabilityHandle,
}

impl Usb {
    pub fn new(interface: CapabilityHandle) -> Self {
        Self {
            kernel: machine(),
            interface,
        }
    }

    fn submit(
        &mut self,
        endpoint: u8,
        transfer: u8,
        buffer: &[u8],
        setup: u64,
    ) -> Result<(), Fault> {
        let argument = endpoint_argument(endpoint, transfer);
        for _ in 0..BIND_ATTEMPTS {
            let errno = self
                .kernel
                .usb_submit(&self.interface, argument, buffer, setup)
                .errno;
            if errno == 0 {
                return Ok(());
            }
            if errno != abi_errno::EBADF {
                return Err(Fault::Disconnected);
            }
            let _ = self.kernel.wait_ms(BIND_RETRY_MS);
        }
        Err(Fault::Disconnected)
    }

    fn complete(&mut self, endpoint: u8, transfer: u8, out: &mut [u8]) -> Result<usize, Fault> {
        let mut wait = CapabilityHandle::empty();
        if self.kernel.wait_create(&mut wait).errno != 0 {
            return Err(Fault::Disconnected);
        }
        let registration = WaitRegistration {
            wait,
            subject: self.interface,
            key: 1,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_USB_TRANSFER,
        };
        let mut events = [WaitEvent::empty(); 2];
        let registered = self.kernel.wait_register(&registration).errno;
        let waited = if registered == 0 {
            self.kernel
                .wait(&wait, &mut events, TRANSFER_TIMEOUT_MS)
                .errno
        } else {
            registered
        };
        let _ = self.kernel.wait_close(&wait);
        match waited {
            0 => {}
            abi_errno::ETIMEDOUT => return Err(Fault::Timeout),
            _ => return Err(Fault::Disconnected),
        }
        let argument = endpoint_argument(endpoint, transfer);
        let collected = self.kernel.usb_collect(&self.interface, argument, out);
        if collected.errno != 0 {
            return Err(Fault::Stalled);
        }
        Ok(collected.result as usize)
    }
}

impl Transport for Usb {
    fn control_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), Fault> {
        let [low, high] = (data.len() as u16).to_le_bytes();
        let [value_low, value_high] = value.to_le_bytes();
        let setup = u64::from_le_bytes([
            CONTROL_OUT_VENDOR_DEVICE,
            request,
            value_low,
            value_high,
            0,
            0,
            low,
            high,
        ]);
        self.submit(ENDPOINT_CONTROL, TRANSFER_CONTROL, data, setup)?;
        self.complete(ENDPOINT_CONTROL, TRANSFER_CONTROL, &mut [])
            .map(|_| ())
    }

    fn interrupt_out(&mut self, frame: &[u8]) -> Result<(), Fault> {
        self.submit(ENDPOINT_INTERRUPT_OUT, TRANSFER_INTERRUPT, frame, 0)?;
        self.complete(ENDPOINT_INTERRUPT_OUT, TRANSFER_INTERRUPT, &mut [])
            .map(|_| ())
    }

    fn interrupt_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.submit(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT, out, 0)?;
        self.complete(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT, out)
    }

    fn pause(&mut self, microseconds: u32) {
        let _ = self.kernel.wait_ms(u64::from(microseconds.div_ceil(1000)));
    }
}
