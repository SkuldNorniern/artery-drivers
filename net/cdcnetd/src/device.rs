use artery_abi::errno as abi_errno;
use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::usb::{
    CAPABILITY_USB_INTERFACE, TRANSFER_BULK, TRANSFER_CONTROL, TRANSFER_INTERRUPT,
    endpoint_argument,
};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_USB_TRANSFER, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::{Kernel, exit, kernel as machine};
use cdcnetd::attach::{Control, Fault, attach};
use cdcnetd::engine::{Buffer, Engine, Lane, Memory, NOTIFY_BYTES, Outcome, Request, Transfer};
use core::slice;
use nicport::driver::Nic as NicDriver;
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;

pub const LAYOUT: Layout = Layout {
    receive_slots: 16,
    transmit_slots: 16,
    slot_bytes: 2048,
};

const SCRATCH_BYTES: usize = 8192;
const BIND_ATTEMPTS: u32 = 600;
const BIND_RETRY_MS: u64 = 100;
const CONTROL_TIMEOUT_MS: i64 = 5_000;
const PUMP_ROUNDS: usize = 8;
const SUBMITS_PER_ROUND: usize = 16;
const LANES: usize = 3;

struct Shared {
    object: CapabilityHandle,
    base: *mut u8,
    bytes: usize,
}

fn shared(kernel: &mut Kernel, bytes: usize) -> Option<Shared> {
    let mut object = CapabilityHandle::empty();
    if kernel.mem_object_create(bytes as u64, &mut object).errno != 0 {
        return None;
    }
    let mut base = 0u64;
    let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
    if kernel.mem_object_map(&object, rights, &mut base).errno != 0 || base == 0 {
        return None;
    }
    Some(Shared {
        object,
        base: base as *mut u8,
        bytes,
    })
}

struct Bus<'a> {
    kernel: &'a mut Kernel,
    interface: CapabilityHandle,
}

impl Bus<'_> {
    fn submit(&mut self, setup: [u8; 8], buffer: &[u8]) -> Result<(), Fault> {
        let argument = endpoint_argument(0, TRANSFER_CONTROL);
        let setup = u64::from_le_bytes(setup);
        for _ in 0..BIND_ATTEMPTS {
            match self
                .kernel
                .usb_submit(&self.interface, argument, buffer, setup)
                .errno
            {
                0 => return Ok(()),
                abi_errno::EBADF => {
                    let _ = self.kernel.wait_ms(BIND_RETRY_MS);
                }
                _ => return Err(Fault),
            }
        }
        Err(Fault)
    }

    fn completed(&mut self) -> Result<(), Fault> {
        let mut wait = CapabilityHandle::empty();
        if self.kernel.wait_create(&mut wait).errno != 0 {
            return Err(Fault);
        }
        let registration = WaitRegistration {
            wait,
            subject: self.interface,
            key: 1,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_USB_TRANSFER,
        };
        let mut events = [WaitEvent::empty(); 2];
        let waited = if self.kernel.wait_register(&registration).errno == 0 {
            self.kernel
                .wait(&wait, &mut events, CONTROL_TIMEOUT_MS)
                .errno
        } else {
            abi_errno::EINVAL
        };
        let _ = self.kernel.wait_close(&wait);
        if waited == 0 { Ok(()) } else { Err(Fault) }
    }
}

impl Control for Bus<'_> {
    fn transfer(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        let mut empty = [0u8; 1];
        let buffer = if data.is_empty() {
            &mut empty[..0]
        } else {
            data
        };
        self.submit(setup, buffer)?;
        self.completed()?;
        let argument = endpoint_argument(0, TRANSFER_CONTROL);
        let collected = self.kernel.usb_collect(&self.interface, argument, buffer);
        if collected.errno != 0 {
            return Err(Fault);
        }
        Ok(collected.result as usize)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        match self
            .kernel
            .usb_set_alternate(&self.interface, interface, alternate)
            .errno
        {
            0 => Ok(()),
            _ => Err(Fault),
        }
    }
}

pub struct Nic {
    kernel: Kernel,
    interface: CapabilityHandle,
    engine: Engine,
    pool: Shared,
    handoff: CapabilityHandle,
    scratch: Shared,
    mac: [u8; 6],
    inflight: [Option<Request>; LANES],
    notification: [u8; NOTIFY_BYTES],
}

fn memory<'a>(pool: &Shared, scratch: &Shared) -> Memory<'a> {
    // SAFETY: both regions were mapped by this process for `bytes` bytes and stay mapped for its
    // life. The pool is shared with the packet service by slot ownership: a slot is touched here
    // only while this driver holds it, and the scratch region is never shared.
    unsafe {
        Memory {
            pool: slice::from_raw_parts_mut(pool.base, pool.bytes),
            scratch: slice::from_raw_parts_mut(scratch.base, scratch.bytes),
        }
    }
}

const fn lane_index(lane: Lane) -> usize {
    match lane {
        Lane::Notify => 0,
        Lane::Receive => 1,
        Lane::Transmit => 2,
    }
}

impl Nic {
    fn attach(kernel: &mut Kernel, interface: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let attached = attach(&mut Bus {
            kernel,
            interface: *interface,
        })
        .map_err(|_| &b"the device is not a usable network function"[..])?;
        let (Some(pool), Some(scratch)) = (
            shared(kernel, LAYOUT.bytes() as usize),
            shared(kernel, SCRATCH_BYTES),
        ) else {
            return Err(b"memory for packets was refused");
        };
        let mut handoff = CapabilityHandle::empty();
        let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
        if kernel
            .mem_object_narrow(&pool.object, rights, &mut handoff)
            .errno
            != 0
        {
            return Err(b"the packet pool could not be shared");
        }
        Ok(Self {
            kernel: machine(),
            interface: *interface,
            engine: Engine::new(attached.function, LAYOUT, attached.limits, attached.in_size),
            pool,
            handoff,
            scratch,
            mac: attached.mac,
            inflight: [None; LANES],
            notification: [0; NOTIFY_BYTES],
        })
    }

    fn submit(&mut self, request: Request) -> Result<(), i32> {
        let argument = match request.transfer {
            Transfer::Interrupt { .. } => endpoint_argument(request.endpoint, TRANSFER_INTERRUPT),
            Transfer::Region { .. } => endpoint_argument(request.endpoint, TRANSFER_BULK),
        };
        let errno = match request.transfer {
            Transfer::Interrupt { length } => {
                let buffer = [0u8; NOTIFY_BYTES];
                self.kernel
                    .usb_submit(&self.interface, argument, &buffer[..length], 0)
                    .errno
            }
            Transfer::Region {
                buffer,
                offset,
                length,
            } => {
                let object = match buffer {
                    Buffer::Pool => &self.pool.object,
                    Buffer::Scratch => &self.scratch.object,
                };
                self.kernel
                    .usb_submit_region(
                        &self.interface,
                        argument,
                        object,
                        (offset as u64, length as u64),
                    )
                    .errno
            }
        };
        if errno == 0 { Ok(()) } else { Err(errno) }
    }

    fn collect(&mut self, request: Request) -> Option<Result<usize, i32>> {
        let (argument, out) = match request.transfer {
            Transfer::Interrupt { .. } => (
                endpoint_argument(request.endpoint, TRANSFER_INTERRUPT),
                &mut self.notification[..],
            ),
            Transfer::Region { .. } => (
                endpoint_argument(request.endpoint, TRANSFER_BULK),
                &mut self.notification[..0],
            ),
        };
        let reply = self.kernel.usb_collect(&self.interface, argument, out);
        match reply.errno {
            0 => Some(Ok(reply.result as usize)),
            abi_errno::EAGAIN => None,
            errno => Some(Err(errno)),
        }
    }

    fn pump(&mut self) {
        for _ in 0..PUMP_ROUNDS {
            let mut progress = false;
            for _ in 0..SUBMITS_PER_ROUND {
                let mut memory = memory(&self.pool, &self.scratch);
                let Some(request) = self.engine.next_request(&mut memory) else {
                    break;
                };
                progress = true;
                match self.submit(request) {
                    Ok(()) => self.inflight[lane_index(request.lane)] = Some(request),
                    Err(abi_errno::EBADF) => exit(&mut self.kernel, 0),
                    Err(_) => self
                        .engine
                        .finished(request.lane, Outcome::Failed, &mut memory),
                }
            }
            for lane in [Lane::Notify, Lane::Receive, Lane::Transmit] {
                let Some(request) = self.inflight[lane_index(lane)] else {
                    continue;
                };
                let Some(result) = self.collect(request) else {
                    continue;
                };
                self.inflight[lane_index(lane)] = None;
                progress = true;
                let mut memory = memory(&self.pool, &self.scratch);
                let notification = self.notification;
                match result {
                    Ok(moved) if lane == Lane::Notify => {
                        let bytes = &notification[..moved.min(NOTIFY_BYTES)];
                        self.engine
                            .finished(lane, Outcome::Notification(bytes), &mut memory);
                    }
                    Ok(moved) => self
                        .engine
                        .finished(lane, Outcome::Moved(moved), &mut memory),
                    Err(abi_errno::EBADF) => exit(&mut self.kernel, 0),
                    Err(_) => self.engine.finished(lane, Outcome::Failed, &mut memory),
                }
            }
            if !progress {
                break;
            }
        }
    }
}

impl NicDriver for Nic {
    const NAME: &'static [u8] = b"cdcnetd";
    const LAYOUT: Layout = LAYOUT;
    const GRANT: u32 = CAPABILITY_USB_INTERFACE;

    fn open(kernel: &mut Kernel, grant: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        Self::attach(kernel, grant)
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn pool(&self) -> CapabilityHandle {
        self.handoff
    }

    fn await_link(&mut self, _kernel: &mut Kernel) -> bool {
        self.pump();
        self.engine.link_up()
    }

    fn link_up(&self) -> bool {
        self.engine.link_up()
    }

    fn megabits(&self) -> u32 {
        self.engine.megabits()
    }

    fn link_changed(&mut self) -> Option<bool> {
        self.engine.link_changed()
    }

    fn acknowledge(&mut self) {
        self.pump();
    }

    fn reap_received(&mut self, out: &mut [Frame]) -> usize {
        self.pump();
        let mut memory = memory(&self.pool, &self.scratch);
        let count = self.engine.reap_received(&mut memory, out);
        self.pump();
        count
    }

    fn repost(&mut self, slot: SlotRef) -> bool {
        let reposted = self.engine.repost(slot);
        self.pump();
        reposted
    }

    fn transmit(&mut self, frame: Frame) -> bool {
        let queued = self.engine.transmit(frame);
        self.pump();
        queued
    }

    fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        self.pump();
        self.engine.reap_transmitted(out)
    }
}
