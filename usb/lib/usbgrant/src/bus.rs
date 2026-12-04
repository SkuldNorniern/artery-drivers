use artery_abi::errno as abi_errno;
use artery_abi::usb::{TRANSFER_BULK, TRANSFER_INTERRUPT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Stalled,
    Timeout,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    Memory(i32),
    Wait(i32),
    NotBound(i32),
}

impl OpenError {
    pub const fn errno(self) -> i32 {
        match self {
            Self::Memory(errno) | Self::Wait(errno) | Self::NotBound(errno) => errno,
        }
    }

    pub const fn reason(self) -> &'static [u8] {
        match self {
            Self::Memory(_) => b"usb transfer memory refused",
            Self::Wait(_) => b"usb wait object refused",
            Self::NotBound(_) => b"usb interface not bound to a device",
        }
    }
}

pub fn registered(errno: i32) -> Result<(), OpenError> {
    match errno {
        0 => Ok(()),
        abi_errno::EBADF => Err(OpenError::NotBound(errno)),
        _ => Err(OpenError::Wait(errno)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pipe {
    pub address: u8,
    pub transfer: u8,
}

impl Pipe {
    pub const fn bulk(address: u8) -> Self {
        Self {
            address,
            transfer: TRANSFER_BULK,
        }
    }

    pub const fn interrupt(address: u8) -> Self {
        Self {
            address,
            transfer: TRANSFER_INTERRUPT,
        }
    }
}

pub trait Control {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault>;
    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault>;
    fn pause(&mut self, microseconds: u32);
}

impl<T: Control + ?Sized> Control for &mut T {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        (**self).control(setup, data)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        (**self).set_alternate(interface, alternate)
    }

    fn pause(&mut self, microseconds: u32) {
        (**self).pause(microseconds);
    }
}

pub trait Pipes: Control {
    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault>;
    fn submit_in(&mut self, pipe: Pipe, length: usize) -> Result<(), Fault>;
    fn collect_with(
        &mut self,
        pipe: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>>;

    fn collect_in(&mut self, pipe: Pipe, out: &mut [u8]) -> Option<Result<usize, Fault>> {
        self.collect_with(pipe, &mut |bytes| {
            let count = bytes.len().min(out.len());
            out[..count].copy_from_slice(&bytes[..count]);
        })
    }

    fn await_completion(&mut self, _timeout_ms: u32) -> Result<u32, Fault> {
        self.pause(1000);
        Ok(1)
    }

    fn receive(&mut self, pipe: Pipe, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        self.submit_in(pipe, out.len())?;
        let mut remaining = timeout_ms;
        loop {
            if let Some(done) = self.collect_in(pipe, out) {
                return done;
            }
            if remaining == 0 {
                return Err(Fault::Timeout);
            }
            let spent = self.await_completion(remaining)?;
            remaining = remaining.saturating_sub(spent.max(1));
        }
    }
}

pub const fn setup(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    let [value_low, value_high] = value.to_le_bytes();
    let [index_low, index_high] = index.to_le_bytes();
    let [length_low, length_high] = length.to_le_bytes();
    [
        request_type,
        request,
        value_low,
        value_high,
        index_low,
        index_high,
        length_low,
        length_high,
    ]
}
