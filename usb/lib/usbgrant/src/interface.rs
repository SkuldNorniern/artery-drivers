use crate::bus::{Control, Failure, Failures, Fault, OpenError, Pipe, Pipes, registered};
use crate::region::Region;
use artery_abi::errno as abi_errno;
use artery_abi::usb::{TRANSFER_BULK, TRANSFER_BYTES_MAX, TRANSFER_CONTROL, endpoint_argument};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_USB_TRANSFER, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::Kernel;
use artery_program::time::monotonic_ns;
use core::hint::spin_loop;

const BIND_ATTEMPTS: u32 = 600;
const BIND_RETRY_MS: u64 = 100;
const COMPLETE_TIMEOUT_MS: i64 = 5_000;
const SPURIOUS_WAKE_MS: u64 = 1;
const LANES: usize = 4;
const USB_KEY: u64 = 1;
const MICROSECONDS_PER_MILLISECOND: u32 = 1000;
const NANOSECONDS_PER_MICROSECOND: u64 = 1000;
const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;

struct Lane {
    pipe: Pipe,
    region: Option<Region>,
    flying: bool,
}

pub struct Interface {
    kernel: Kernel,
    handle: CapabilityHandle,
    blocking: CapabilityHandle,
    watcher: CapabilityHandle,
    outbound: Region,
    lanes: [Option<Lane>; LANES],
    region_bytes: usize,
    gone: bool,
    failures: Failures,
}

fn register(
    kernel: &mut Kernel,
    wait: CapabilityHandle,
    subject: CapabilityHandle,
    key: u64,
    source: u32,
) -> i32 {
    let registration = WaitRegistration {
        wait,
        subject,
        key,
        trigger: WAIT_TRIGGER_LEVEL,
        source,
    };
    kernel.wait_register(&registration).status
}

impl Interface {
    pub fn open(
        mut kernel: Kernel,
        handle: CapabilityHandle,
        region_bytes: usize,
    ) -> Result<Self, OpenError> {
        let outbound = Region::create(&mut kernel, region_bytes).map_err(OpenError::Memory)?;
        let mut blocking = CapabilityHandle::empty();
        let mut watcher = CapabilityHandle::empty();
        for wait in [&mut blocking, &mut watcher] {
            let created = kernel.wait_create(wait).status;
            if created != 0 {
                return Err(OpenError::Wait(created));
            }
        }
        for wait in [blocking, watcher] {
            registered(register(
                &mut kernel,
                wait,
                handle,
                USB_KEY,
                WAIT_SOURCE_USB_TRANSFER,
            ))?;
        }
        Ok(Self {
            kernel,
            handle,
            blocking,
            watcher,
            outbound,
            lanes: [const { None }; LANES],
            region_bytes,
            gone: false,
            failures: Failures::default(),
        })
    }

    pub const fn handle(&self) -> CapabilityHandle {
        self.handle
    }

    pub const fn gone(&self) -> bool {
        self.gone
    }

    pub const fn last_failure(&self) -> Option<Failure> {
        self.failures.last()
    }

    pub fn watch(&mut self, subject: CapabilityHandle, key: u64, source: u32) -> bool {
        register(&mut self.kernel, self.watcher, subject, key, source) == 0
    }

    pub fn wait_events(&mut self, events: &mut [WaitEvent], timeout_ms: i64) -> bool {
        self.kernel.wait(&self.watcher, events, timeout_ms).status == 0
    }

    pub fn region(&mut self, bytes: usize) -> Result<Region, i32> {
        Region::create(&mut self.kernel, bytes)
    }

    pub fn submit_region(
        &mut self,
        pipe: Pipe,
        region: &Region,
        offset: usize,
        length: usize,
    ) -> Result<(), Fault> {
        self.submit_object(pipe, region.object, offset, length)
    }

    fn submit_object(
        &mut self,
        pipe: Pipe,
        object: CapabilityHandle,
        offset: usize,
        length: usize,
    ) -> Result<(), Fault> {
        let argument = endpoint_argument(pipe.address, pipe.transfer);
        let errno = self
            .kernel
            .usb_submit_region(
                &self.handle,
                argument,
                &object,
                (offset as u64, length as u64),
            )
            .status;
        self.submitted(pipe, errno)
    }

    pub fn submit_bytes(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault> {
        let argument = endpoint_argument(pipe.address, pipe.transfer);
        let errno = self
            .kernel
            .usb_submit(&self.handle, argument, data, 0)
            .status;
        self.submitted(pipe, errno)
    }

    pub fn collect(&mut self, pipe: Pipe, out: &mut [u8]) -> Option<Result<usize, Fault>> {
        let argument = endpoint_argument(pipe.address, pipe.transfer);
        let reply = self.kernel.usb_collect(&self.handle, argument, out);
        match reply.status {
            0 => Some(Ok(reply.result as usize)),
            abi_errno::EAGAIN => None,
            errno => Some(Err(self.failed(pipe, errno))),
        }
    }

    fn failed(&mut self, pipe: Pipe, errno: i32) -> Fault {
        let fault = self.failures.record(pipe, errno);
        self.gone |= fault == Fault::Disconnected;
        fault
    }

    fn submitted(&mut self, pipe: Pipe, errno: i32) -> Result<(), Fault> {
        if errno == 0 {
            Ok(())
        } else {
            Err(self.failed(pipe, errno))
        }
    }

    fn submit_control(&mut self, setup: [u8; 8], buffer: &[u8]) -> Result<(), Fault> {
        let argument = endpoint_argument(0, TRANSFER_CONTROL);
        let setup = u64::from_le_bytes(setup);
        for _ in 0..BIND_ATTEMPTS {
            match self
                .kernel
                .usb_submit(&self.handle, argument, buffer, setup)
                .status
            {
                0 => return Ok(()),
                abi_errno::EBADF => {
                    let _ = self.kernel.wait_ms(BIND_RETRY_MS);
                }
                errno => {
                    return Err(self.failed(
                        Pipe {
                            address: 0,
                            transfer: TRANSFER_CONTROL,
                        },
                        errno,
                    ));
                }
            }
        }
        Err(self.failed(
            Pipe {
                address: 0,
                transfer: TRANSFER_CONTROL,
            },
            abi_errno::EBADF,
        ))
    }

    fn complete(&mut self, pipe: Pipe, out: &mut [u8]) -> Result<usize, Fault> {
        let mut events = [WaitEvent::empty(); 2];
        let mut woken = false;
        loop {
            match self.collect(pipe, out) {
                Some(done) => return done,
                None if woken => {
                    let _ = self.kernel.wait_ms(SPURIOUS_WAKE_MS);
                }
                None => {}
            }
            match self
                .kernel
                .wait(&self.blocking, &mut events, COMPLETE_TIMEOUT_MS)
                .status
            {
                0 => woken = true,
                abi_errno::ETIMEDOUT => return Err(Fault::Timeout),
                _ => return Err(Fault::Disconnected),
            }
        }
    }

    fn lane(&mut self, pipe: Pipe) -> Result<usize, Fault> {
        if let Some(index) = self
            .lanes
            .iter()
            .position(|lane| lane.as_ref().is_some_and(|lane| lane.pipe == pipe))
        {
            return Ok(index);
        }
        let index = self
            .lanes
            .iter()
            .position(Option::is_none)
            .ok_or(Fault::Stalled)?;
        let region = if pipe.transfer == TRANSFER_BULK {
            Some(Region::create(&mut self.kernel, self.region_bytes).map_err(|_| Fault::Stalled)?)
        } else {
            None
        };
        self.lanes[index] = Some(Lane {
            pipe,
            region,
            flying: false,
        });
        Ok(index)
    }
}

impl Control for Interface {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let mut empty = [0u8; 1];
        let buffer = if data.is_empty() {
            &mut empty[..0]
        } else {
            data
        };
        self.submit_control(setup, buffer)?;
        self.complete(
            Pipe {
                address: 0,
                transfer: TRANSFER_CONTROL,
            },
            buffer,
        )
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        let errno = self
            .kernel
            .usb_set_alternate(&self.handle, interface, alternate)
            .status;
        self.submitted(
            Pipe {
                address: 0,
                transfer: TRANSFER_CONTROL,
            },
            errno,
        )
    }

    fn pause(&mut self, microseconds: u32) {
        if microseconds >= MICROSECONDS_PER_MILLISECOND {
            let _ = self.kernel.wait_ms(u64::from(
                microseconds.div_ceil(MICROSECONDS_PER_MILLISECOND),
            ));
            return;
        }
        let start = monotonic_ns().unwrap_or(0);
        while monotonic_ns().unwrap_or(u64::MAX).saturating_sub(start)
            < u64::from(microseconds) * NANOSECONDS_PER_MICROSECOND
        {
            spin_loop();
        }
    }
}

impl Pipes for Interface {
    fn await_completion(&mut self, timeout_ms: u32) -> Result<u32, Fault> {
        let started = monotonic_ns().unwrap_or(0);
        let mut events = [WaitEvent::empty(); 2];
        match self
            .kernel
            .wait(&self.blocking, &mut events, i64::from(timeout_ms))
            .status
        {
            0 | abi_errno::ETIMEDOUT => {}
            _ => return Err(Fault::Disconnected),
        }
        let spent_ns = monotonic_ns().unwrap_or(started).saturating_sub(started);
        Ok(u32::try_from(spent_ns / NANOSECONDS_PER_MILLISECOND).unwrap_or(u32::MAX))
    }

    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault> {
        if pipe.transfer != TRANSFER_BULK {
            self.submit_bytes(pipe, data)?;
            return self.complete(pipe, &mut []).map(drop);
        }
        if data.len() > self.region_bytes {
            return Err(Fault::Stalled);
        }
        // SAFETY: every outbound transfer completes before `send` returns, so nothing is in
        // flight on the region while it is written, and it is borrowed only here.
        unsafe { self.outbound.bytes_mut(data.len()) }.copy_from_slice(data);
        self.submit_object(pipe, self.outbound.object, 0, data.len())?;
        self.complete(pipe, &mut []).map(drop)
    }

    fn submit_in(&mut self, pipe: Pipe, length: usize) -> Result<(), Fault> {
        let index = self.lane(pipe)?;
        let Some(lane) = self.lanes[index].as_mut() else {
            return Err(Fault::Stalled);
        };
        if lane.flying {
            return Ok(());
        }
        let object = lane
            .region
            .as_ref()
            .map(|region| (region.object, region.len()));
        lane.flying = true;
        let submitted = match object {
            Some((_, bytes)) if length > bytes => Err(Fault::Stalled),
            Some((object, _)) => self.submit_object(pipe, object, 0, length),
            None => {
                let buffer = [0u8; TRANSFER_BYTES_MAX];
                self.submit_bytes(pipe, &buffer[..length.min(TRANSFER_BYTES_MAX)])
            }
        };
        if submitted.is_err()
            && let Some(lane) = self.lanes[index].as_mut()
        {
            lane.flying = false;
        }
        submitted
    }

    fn collect_with(
        &mut self,
        pipe: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>> {
        let index = self.lanes.iter().position(|lane| {
            lane.as_ref()
                .is_some_and(|lane| lane.pipe == pipe && lane.flying)
        })?;
        if pipe.transfer != TRANSFER_BULK {
            let mut buffer = [0u8; TRANSFER_BYTES_MAX];
            let reply = self.collect(pipe, &mut buffer)?;
            self.lanes[index].as_mut()?.flying = false;
            if let Ok(length) = reply {
                deliver(&buffer[..length.min(TRANSFER_BYTES_MAX)]);
            }
            return Some(reply);
        }
        let reply = self.collect(pipe, &mut [])?;
        let lane = self.lanes[index].as_mut()?;
        lane.flying = false;
        let (Ok(length), Some(region)) = (reply, lane.region.as_mut()) else {
            return Some(reply);
        };
        // SAFETY: the transfer that wrote the region has been collected, so it is idle, and
        // `length` is bounded by the region size inside `bytes_mut`.
        let bytes = unsafe { region.bytes_mut(length) };
        deliver(bytes);
        Some(Ok(bytes.len()))
    }
}
