use crate::air::Air;
use crate::link;
use crate::session::{Session, Sink};
use alloc::vec::Vec;
use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use core::mem;
use core::slice::from_raw_parts_mut;
use ieee80211::Address;
use nicport::VERSION as NIC_VERSION;
use nicport::channel as nic_channel;
use nicport::message::{
    Batch, CAPABILITY_WIRELESS, Frame, Hello, Link, MAX_BATCH, Message as NicMessage, SlotRef,
};
use nicport::pool::Layout;
use wifiport::assembler::Assembler;
use wifiport::channel as wifi_channel;
use wifiport::message::{FrameKind, MAX_BYTES, Message, split};

const LAYOUT: Layout = Layout {
    receive_slots: 16,
    transmit_slots: 16,
    slot_bytes: 2048,
};
const MEGABITS: u32 = 1;
const WIFI_RETRIES: u32 = 32;
const WIFI_RETRY_MS: u64 = 1;
const MTU: u16 = 1500;

pub struct Ports {
    kernel: Kernel,
    wifi: Option<CapabilityHandle>,
    nic: Option<CapabilityHandle>,
    object: CapabilityHandle,
    base: u64,
    free: Vec<SlotRef>,
    frame_id: u8,
    dropped: u16,
}

impl Ports {
    pub fn new(mut kernel: Kernel) -> Option<Self> {
        let mut object = CapabilityHandle::empty();
        let mut base = 0u64;
        let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
        if kernel.mem_object_create(LAYOUT.bytes(), &mut object).status != 0
            || kernel.mem_object_map(&object, rights, &mut base).status != 0
            || base == 0
        {
            return None;
        }
        Some(Self {
            kernel,
            wifi: None,
            nic: None,
            object,
            base,
            free: (0..LAYOUT.receive_slots)
                .map(|slot| SlotRef {
                    slot,
                    generation: 1,
                })
                .collect(),
            frame_id: 0,
            dropped: 0,
        })
    }

    pub fn take_dropped(&mut self) -> u16 {
        mem::take(&mut self.dropped)
    }

    fn push(&mut self, wifi: CapabilityHandle, message: &Message<'_>) -> bool {
        for attempt in 0..WIFI_RETRIES {
            if attempt > 0 {
                let _ = self.kernel.wait_ms(WIFI_RETRY_MS);
            }
            if wifi_channel::send(&mut self.kernel, &wifi, message) {
                return true;
            }
        }
        false
    }

    fn slot(&mut self, slot: u32, length: usize) -> Option<&mut [u8]> {
        if slot >= LAYOUT.slots() || length > LAYOUT.slot_bytes as usize {
            return None;
        }
        let address = self.base + u64::from(slot) * u64::from(LAYOUT.slot_bytes);
        // SAFETY: `base` maps `LAYOUT.bytes()` writable bytes that live as long as this process,
        // and the bounds above keep the slice inside slot `slot`. Receive slots are written only
        // while this driver owns them and transmit slots are read only after netd submitted them.
        Some(unsafe { from_raw_parts_mut(address as *mut u8, length) })
    }

    pub const fn wifi(&self) -> Option<CapabilityHandle> {
        self.wifi
    }

    pub const fn nic(&self) -> Option<CapabilityHandle> {
        self.nic
    }

    pub fn close_wifi(&mut self) {
        self.wifi = None;
    }

    pub fn close_nic(&mut self) {
        self.nic = None;
    }

    pub fn open_wifi(&mut self, endpoint: CapabilityHandle, address: Address) {
        self.wifi = Some(endpoint);
        let _ = wifi_channel::send(&mut self.kernel, &endpoint, &link::hello(address));
    }

    pub fn open_nic(&mut self, endpoint: CapabilityHandle, address: Address, up: bool) {
        self.nic = Some(endpoint);
        let hello = NicMessage::Hello(Hello {
            version: NIC_VERSION,
            mac: address,
            mtu: MTU,
            layout: LAYOUT,
            capabilities: CAPABILITY_WIRELESS,
        });
        let _ = nic_channel::send(&mut self.kernel, &endpoint, &hello, &[self.object]);
        self.carrier(up);
    }

    pub fn serve_stack<A: Air>(
        &mut self,
        assembler: &mut Assembler,
        session: &mut Session,
        air: &mut A,
        now: u64,
    ) {
        let Some(wifi) = self.wifi else {
            return;
        };
        let mut payload = [0u8; MAX_BYTES];
        while let Some(message) = wifi_channel::receive(&mut self.kernel, &wifi, &mut payload) {
            match message {
                Message::Fragment(fragment) => {
                    if let Ok(Some(frame)) = assembler.push(&fragment) {
                        session.frame(air, self, frame.kind, frame.data);
                    }
                }
                other => session.command(air, self, &other, now),
            }
        }
    }

    pub fn serve_nic<A: Air>(&mut self, session: &mut Session, air: &mut A) {
        let Some(nic) = self.nic else {
            return;
        };
        let mut handles = [CapabilityHandle::empty(); 1];
        let mut copy = [0u8; LAYOUT.slot_bytes as usize];
        while let Some((message, _)) = nic_channel::receive(&mut self.kernel, &nic, &mut handles) {
            match message {
                NicMessage::Transmit(batch) => {
                    let mut done = [SlotRef {
                        slot: 0,
                        generation: 0,
                    }; MAX_BATCH];
                    for (index, frame) in batch.as_slice().iter().enumerate() {
                        let length = usize::from(frame.length);
                        if let Some(slot) = self.slot(frame.slot.slot, length) {
                            copy[..length].copy_from_slice(slot);
                            session.ethernet(air, &copy[..length]);
                        }
                        done[index] = frame.slot;
                    }
                    if let Some(batch) = Batch::of(&done[..batch.count], done[0]) {
                        let _ = nic_channel::send(
                            &mut self.kernel,
                            &nic,
                            &NicMessage::TransmitDone(batch),
                            &[],
                        );
                    }
                }
                NicMessage::Return(batch) => self.free.extend_from_slice(batch.as_slice()),
                _ => {}
            }
        }
    }
}

impl Sink for Ports {
    fn stack(&mut self, message: &Message<'_>) {
        if let Some(wifi) = self.wifi {
            let _ = self.push(wifi, message);
        }
    }

    fn frame(&mut self, kind: FrameKind, channel: u8, rssi: i8, data: &[u8]) {
        let Some(wifi) = self.wifi else {
            return;
        };
        self.frame_id = self.frame_id.wrapping_add(1);
        let id = self.frame_id;
        let delivered =
            split(kind, id, channel, rssi, data).all(|fragment| self.push(wifi, &fragment));
        if !delivered {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    fn ethernet(&mut self, frame: &[u8]) {
        let (Some(nic), Some(slot)) = (self.nic, self.free.pop()) else {
            return;
        };
        let length = frame.len();
        let Some(target) = self.slot(slot.slot, length) else {
            self.free.push(slot);
            return;
        };
        target.copy_from_slice(frame);
        let received = Frame {
            slot,
            length: length as u16,
        };
        if let Some(batch) = Batch::of(&[received], received) {
            let _ = nic_channel::send(&mut self.kernel, &nic, &NicMessage::Received(batch), &[]);
        }
    }

    fn carrier(&mut self, up: bool) {
        if let Some(nic) = self.nic {
            let link = NicMessage::Link(Link {
                up,
                megabits: MEGABITS,
            });
            let _ = nic_channel::send(&mut self.kernel, &nic, &link, &[]);
        }
    }
}
