use crate::transport::{Fault, Transport};
use artery_abi::errno as abi_errno;
use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::usb::{TRANSFER_BULK, TRANSFER_CONTROL, TRANSFER_INTERRUPT, endpoint_argument};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_USB_TRANSFER, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::{Kernel, kernel as machine};
use core::slice::{from_raw_parts, from_raw_parts_mut};

const CONTROL_OUT_VENDOR_DEVICE: u8 = 0x40;
const ENDPOINT_CONTROL: u8 = 0;
const ENDPOINT_BULK_OUT: u8 = 0x01;
const ENDPOINT_BULK_IN: u8 = 0x82;
const ENDPOINT_INTERRUPT_OUT: u8 = 0x04;
const ENDPOINT_INTERRUPT_IN: u8 = 0x83;
const BIND_ATTEMPTS: u32 = 600;
const BIND_RETRY_MS: u64 = 100;
const TRANSFER_TIMEOUT_MS: i64 = 5_000;
const SETTLE_ROUNDS: u32 = 8;
const BULK_BYTES: usize = 16_384;
const EVENT_BYTES: usize = 64;

struct Region {
    object: CapabilityHandle,
    base: *mut u8,
}

pub struct Usb {
    kernel: Kernel,
    interface: CapabilityHandle,
    receive: Region,
    transmit: Region,
    bulk_pending: bool,
    bulk_ready: Option<usize>,
    event_pending: bool,
    event_ready: Option<usize>,
    event: [u8; EVENT_BYTES],
}

fn region(kernel: &mut Kernel) -> Option<Region> {
    let mut object = CapabilityHandle::empty();
    if kernel
        .mem_object_create(BULK_BYTES as u64, &mut object)
        .errno
        != 0
    {
        return None;
    }
    let mut base = 0u64;
    let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
    if kernel.mem_object_map(&object, rights, &mut base).errno != 0 || base == 0 {
        return None;
    }
    Some(Region {
        object,
        base: base as *mut u8,
    })
}

impl Usb {
    pub fn new(interface: CapabilityHandle) -> Option<Self> {
        let mut kernel = machine();
        let receive = region(&mut kernel)?;
        let transmit = region(&mut kernel)?;
        Some(Self {
            kernel,
            interface,
            receive,
            transmit,
            bulk_pending: false,
            bulk_ready: None,
            event_pending: false,
            event_ready: None,
            event: [0; EVENT_BYTES],
        })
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

    fn submit_region(
        &mut self,
        endpoint: u8,
        object: CapabilityHandle,
        length: usize,
    ) -> Result<(), Fault> {
        let argument = endpoint_argument(endpoint, TRANSFER_BULK);
        let errno = self
            .kernel
            .usb_submit_region(&self.interface, argument, &object, (0, length as u64))
            .errno;
        if errno == 0 {
            Ok(())
        } else {
            Err(Fault::Disconnected)
        }
    }

    fn wait_transfer(&mut self) -> Result<(), Fault> {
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
            0 => Ok(()),
            abi_errno::ETIMEDOUT => Err(Fault::Timeout),
            _ => Err(Fault::Disconnected),
        }
    }

    fn settle_background(&mut self) -> Result<(), Fault> {
        if self.bulk_pending {
            let argument = endpoint_argument(ENDPOINT_BULK_IN, TRANSFER_BULK);
            let reply = self.kernel.usb_collect(&self.interface, argument, &mut []);
            match reply.errno {
                0 => {
                    self.bulk_pending = false;
                    self.bulk_ready = Some(reply.result as usize);
                }
                abi_errno::EAGAIN => {}
                _ => return Err(Fault::Stalled),
            }
        }
        if self.event_pending {
            let argument = endpoint_argument(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT);
            let reply = self
                .kernel
                .usb_collect(&self.interface, argument, &mut self.event);
            match reply.errno {
                0 => {
                    self.event_pending = false;
                    self.event_ready = Some(reply.result as usize);
                }
                abi_errno::EAGAIN => {}
                _ => return Err(Fault::Stalled),
            }
        }
        Ok(())
    }

    fn complete(&mut self, endpoint: u8, transfer: u8, out: &mut [u8]) -> Result<usize, Fault> {
        let argument = endpoint_argument(endpoint, transfer);
        for _ in 0..SETTLE_ROUNDS {
            self.wait_transfer()?;
            self.settle_background()?;
            let collected = self.kernel.usb_collect(&self.interface, argument, out);
            match collected.errno {
                0 => return Ok(collected.result as usize),
                abi_errno::EAGAIN => {}
                _ => return Err(Fault::Stalled),
            }
        }
        Err(Fault::Timeout)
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
        if let Some(length) = self.event_ready.take() {
            let count = length.min(out.len());
            out[..count].copy_from_slice(&self.event[..count]);
            return Ok(count);
        }
        if !self.event_pending {
            let request = [0u8; EVENT_BYTES];
            self.submit(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT, &request, 0)?;
            self.event_pending = true;
        }
        let mut buffer = [0u8; EVENT_BYTES];
        let length = self.complete(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT, &mut buffer)?;
        self.event_pending = false;
        let count = length.min(out.len());
        out[..count].copy_from_slice(&buffer[..count]);
        Ok(count)
    }

    fn event_in(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.settle_background()?;
        if let Some(length) = self.event_ready.take() {
            let count = length.min(out.len());
            out[..count].copy_from_slice(&self.event[..count]);
            return Ok(count);
        }
        if !self.event_pending {
            let request = [0u8; EVENT_BYTES];
            self.submit(ENDPOINT_INTERRUPT_IN, TRANSFER_INTERRUPT, &request, 0)?;
            self.event_pending = true;
        }
        Ok(0)
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<(), Fault> {
        if data.len() > BULK_BYTES {
            return Err(Fault::Stalled);
        }
        // SAFETY: `transmit.base` maps BULK_BYTES writable bytes for the life of this process,
        // the length check above keeps the copy inside them, and no transfer is using the region
        // because every bulk-out is completed before this function returns.
        unsafe { from_raw_parts_mut(self.transmit.base, data.len()) }.copy_from_slice(data);
        self.submit_region(ENDPOINT_BULK_OUT, self.transmit.object, data.len())?;
        self.complete(ENDPOINT_BULK_OUT, TRANSFER_BULK, &mut [])
            .map(|_| ())
    }

    fn bulk_in(&mut self, deliver: &mut dyn FnMut(&[u8])) -> Result<bool, Fault> {
        self.settle_background()?;
        if let Some(length) = self.bulk_ready.take() {
            // SAFETY: `receive.base` maps BULK_BYTES bytes for the life of this process and the
            // kernel reported `length` bytes written by the completed transfer, which is no
            // longer in flight because `bulk_pending` was cleared when it was collected.
            deliver(unsafe { from_raw_parts(self.receive.base, length.min(BULK_BYTES)) });
            return Ok(true);
        }
        if !self.bulk_pending {
            self.submit_region(ENDPOINT_BULK_IN, self.receive.object, BULK_BYTES)?;
            self.bulk_pending = true;
        }
        Ok(false)
    }

    fn pause(&mut self, microseconds: u32) {
        let _ = self.kernel.wait_ms(u64::from(microseconds.div_ceil(1000)));
    }
}
