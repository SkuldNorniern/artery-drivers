use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::CapabilityHandle;
use artery_program::{Kernel, exit, kernel as machine};
use cdcnetd::attach::attach;
use cdcnetd::engine::{Buffer, Engine, Lane, Memory, NOTIFY_BYTES, Outcome, Request, Transfer};
use nicport::driver::Nic as NicDriver;
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;
use usbgrant::bus::{Fault, Pipe};
use usbgrant::interface::Interface;
use usbgrant::region::Region;

pub const LAYOUT: Layout = Layout {
    receive_slots: 16,
    transmit_slots: 16,
    slot_bytes: 2048,
};

const SCRATCH_BYTES: usize = 8192;
const CONTROL_REGION_BYTES: usize = 4096;
const PUMP_ROUNDS: usize = 8;
const SUBMITS_PER_ROUND: usize = 16;
const LANES: usize = 3;

pub struct Nic {
    interface: Interface,
    engine: Engine,
    pool: Region,
    handoff: CapabilityHandle,
    scratch: Region,
    mac: [u8; 6],
    inflight: [Option<Request>; LANES],
    notification: [u8; NOTIFY_BYTES],
}

fn memory<'a>(pool: &'a mut Region, scratch: &'a mut Region) -> Memory<'a> {
    let (pool_bytes, scratch_bytes) = (pool.len(), scratch.len());
    // SAFETY: both regions were mapped by this process and stay mapped for its life. The pool is
    // shared with the packet service by slot ownership: a slot is touched here only while this
    // driver holds it, and the scratch region is never shared.
    unsafe {
        Memory {
            pool: pool.bytes_mut(pool_bytes),
            scratch: scratch.bytes_mut(scratch_bytes),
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
    fn attach(kernel: &mut Kernel, handle: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let Some(mut interface) = Interface::open(machine(), *handle, CONTROL_REGION_BYTES) else {
            return Err(b"memory for usb transfers was refused");
        };
        let attached = attach(&mut interface)
            .map_err(|_| &b"the device is not a usable network function"[..])?;
        let (Some(pool), Some(scratch)) = (
            Region::create(kernel, LAYOUT.bytes() as usize),
            Region::create(kernel, SCRATCH_BYTES),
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
            interface,
            engine: Engine::new(attached.function, LAYOUT, attached.limits, attached.in_size),
            pool,
            handoff,
            scratch,
            mac: attached.mac,
            inflight: [None; LANES],
            notification: [0; NOTIFY_BYTES],
        })
    }

    fn submit(&mut self, request: Request) -> Result<(), Fault> {
        match request.transfer {
            Transfer::Interrupt { length } => {
                let buffer = [0u8; NOTIFY_BYTES];
                self.interface
                    .submit_bytes(Pipe::interrupt(request.endpoint), &buffer[..length])
            }
            Transfer::Region {
                buffer,
                offset,
                length,
            } => {
                let region = match buffer {
                    Buffer::Pool => &self.pool,
                    Buffer::Scratch => &self.scratch,
                };
                self.interface
                    .submit_region(Pipe::bulk(request.endpoint), region, offset, length)
            }
        }
    }

    fn collect(&mut self, request: Request) -> Option<Result<usize, Fault>> {
        match request.transfer {
            Transfer::Interrupt { .. } => self
                .interface
                .collect(Pipe::interrupt(request.endpoint), &mut self.notification),
            Transfer::Region { .. } => self
                .interface
                .collect(Pipe::bulk(request.endpoint), &mut []),
        }
    }

    fn pump(&mut self) {
        for _ in 0..PUMP_ROUNDS {
            let mut progress = false;
            for _ in 0..SUBMITS_PER_ROUND {
                let Some(request) = self
                    .engine
                    .next_request(&mut memory(&mut self.pool, &mut self.scratch))
                else {
                    break;
                };
                progress = true;
                match self.submit(request) {
                    Ok(()) => self.inflight[lane_index(request.lane)] = Some(request),
                    Err(Fault::Disconnected) => exit(&mut machine(), 0),
                    Err(_) => self.engine.finished(
                        request.lane,
                        Outcome::Failed,
                        &mut memory(&mut self.pool, &mut self.scratch),
                    ),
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
                let mut memory = memory(&mut self.pool, &mut self.scratch);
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
                    Err(Fault::Disconnected) => exit(&mut machine(), 0),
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
        let mut memory = memory(&mut self.pool, &mut self.scratch);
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
