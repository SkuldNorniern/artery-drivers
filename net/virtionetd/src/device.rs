use artery_abi::capability::{CAPABILITY_DT_IRQ_1, CAPABILITY_DT_REGION_1};
use artery_abi::wait::CapabilityHandle;
use artery_program::{Kernel, exit, require};
use core::ptr::{read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nicport::driver::{Dma, Nic as NicDriver, WakeSource, dma, set_dma_budget};
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;
use virtiotransport::modern::{Doorbell, Error, Modern, Queue};

pub const LAYOUT: Layout = Layout {
    receive_slots: 32,
    transmit_slots: 16,
    slot_bytes: 2048,
};

const DEVICE_NET: u32 = 1;
const FEATURE_MAC: u32 = 1 << 5;
const FEATURE_STATUS: u32 = 1 << 16;
const CONFIG_MAC: usize = 0;
const CONFIG_STATUS: usize = 6;
const LINK_UP: u16 = 1;
const LINK_POLLS: u32 = 3000;

const HEADER_BYTES: usize = 12;
const DESCRIPTOR_BYTES: usize = 16;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

const RECEIVE_QUEUE: u16 = 0;
const TRANSMIT_QUEUE: u16 = 1;
const RECEIVE_CHAINS: u32 = LAYOUT.receive_slots;
const TRANSMIT_CHAINS: u32 = LAYOUT.transmit_slots;
const HEADER_SLOTS: u64 = (RECEIVE_CHAINS + TRANSMIT_CHAINS) as u64;

const RINGS_RECEIVE: u64 = 0;
const RINGS_TRANSMIT: u64 = 1;
const POOL: u64 = 2;
const HEADERS: u64 = 3;

/// One virtqueue in its own DMA memory: the descriptor table, the available ring, then the used
/// ring at the next four-byte boundary. Each slot of the pool owns a fixed chain of two
/// descriptors (header, then data), so a chain is named by its head and needs no free list.
struct Ring {
    base: *mut u8,
    size: u16,
    next_available: u16,
    last_used: u16,
    doorbell: Doorbell,
}

impl Ring {
    /// The offset of the used ring: the available ring follows the table, and the used ring starts
    /// at the next four-byte boundary.
    fn used_offset(size: u16) -> usize {
        (16 * usize::from(size) + 6 + 2 * usize::from(size)).next_multiple_of(4)
    }

    fn bytes(size: u16) -> usize {
        Self::used_offset(size) + 6 + 8 * usize::from(size)
    }

    /// The queue addresses of a ring of `size` entries laid out in `memory`.
    fn queue(memory: &Dma, size: u16) -> Queue {
        Queue {
            size,
            descriptors: memory.device,
            driver: memory.device + 16 * u64::from(size),
            device: memory.device + Self::used_offset(size) as u64,
        }
    }

    fn new(memory: &Dma, size: u16, doorbell: Doorbell) -> Self {
        // SAFETY: the DMA allocation is `bytes(size)` long and the virtual base maps all of it.
        unsafe { write_bytes(memory.virtual_base, 0, Self::bytes(size)) };
        Self {
            base: memory.virtual_base,
            size,
            next_available: 0,
            last_used: 0,
            doorbell,
        }
    }

    fn describe(&mut self, index: u16, address: u64, length: u32, flags: u16, next: u16) {
        let at = self
            .base
            .wrapping_add(DESCRIPTOR_BYTES * usize::from(index));
        // SAFETY: `index` is below the ring size, so the descriptor lies inside the table.
        unsafe {
            write_volatile(at.cast::<u64>(), address);
            write_volatile(at.add(8).cast::<u32>(), length);
            write_volatile(at.add(12).cast::<u16>(), flags);
            write_volatile(at.add(14).cast::<u16>(), next);
        }
    }

    /// Puts the chain headed at `head` on the available ring and advances the index the device
    /// reads. The chain's descriptors are written before the index, so the device sees them whole.
    fn publish(&mut self, head: u16) {
        let slot = 4 + 2 * usize::from(self.next_available % self.size);
        let available = self.base.wrapping_add(16 * usize::from(self.size));
        self.next_available = self.next_available.wrapping_add(1);
        fence(Ordering::SeqCst);
        // SAFETY: the ring slot and the index lie inside the available ring of this queue.
        unsafe {
            write_volatile(available.add(slot).cast::<u16>(), head);
            write_volatile(available.add(2).cast::<u16>(), self.next_available);
        }
        fence(Ordering::SeqCst);
    }

    /// Takes one completed chain off the used ring: its head and the bytes the device wrote.
    fn reap(&mut self) -> Option<(u16, u32)> {
        let used = self.base.wrapping_add(Self::used_offset(self.size));
        // SAFETY: the used index and the element at `last_used` lie inside the used ring.
        let index = unsafe { read_volatile(used.add(2).cast::<u16>()) };
        fence(Ordering::SeqCst);
        if index == self.last_used {
            return None;
        }
        let element = used.wrapping_add(4 + 8 * usize::from(self.last_used % self.size));
        // SAFETY: as above; the element is one `UsedElem` of the ring.
        let (id, length) = unsafe {
            (
                read_volatile(element.cast::<u32>()),
                read_volatile(element.add(4).cast::<u32>()),
            )
        };
        self.last_used = self.last_used.wrapping_add(1);
        Some((id as u16, length))
    }
}

pub struct Nic {
    modern: Modern,
    receive: Ring,
    transmit: Ring,
    headers: Dma,
    pool: Dma,
    mac: [u8; 6],
    status: bool,
    receive_generation: [u32; RECEIVE_CHAINS as usize],
    transmit_slot: [SlotRef; TRANSMIT_CHAINS as usize],
    in_flight: u32,
    link_was_up: bool,
}

impl Nic {
    fn allocate(
        kernel: &mut Kernel,
        grant: &CapabilityHandle,
        queue: u64,
        bytes: usize,
    ) -> Result<Dma, &'static [u8]> {
        if !set_dma_budget(kernel, grant, queue, bytes) {
            return Err(b"dma budget was refused");
        }
        dma(kernel, grant, queue, bytes).ok_or(b"dma memory was refused")
    }

    fn attach(kernel: &mut Kernel, grant: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let (modern, offered) =
            match Modern::open_mmio(kernel, grant, DEVICE_NET, FEATURE_MAC | FEATURE_STATUS) {
                Ok(opened) => opened,
                Err(Error::NoDevice) => exit(kernel, 0),
                Err(error) => return Err(error.reason()),
            };
        if offered & FEATURE_MAC == 0 {
            return Err(b"the device supplies no MAC address");
        }
        let status = offered & FEATURE_STATUS != 0;
        let mut mac = [0u8; 6];
        for (index, byte) in mac.iter_mut().enumerate() {
            *byte = modern.device.read8(CONFIG_MAC + index);
        }
        if mac == [0; 6] || mac[0] & 1 != 0 {
            return Err(b"the device supplies an invalid MAC address");
        }

        let receive_size = (2 * RECEIVE_CHAINS) as u16;
        let transmit_size = (2 * TRANSMIT_CHAINS) as u16;
        let receive_memory =
            Self::allocate(kernel, grant, RINGS_RECEIVE, Ring::bytes(receive_size))?;
        let transmit_memory =
            Self::allocate(kernel, grant, RINGS_TRANSMIT, Ring::bytes(transmit_size))?;
        let pool = Self::allocate(kernel, grant, POOL, LAYOUT.bytes() as usize)?;
        let headers = Self::allocate(kernel, grant, HEADERS, HEADER_SLOTS as usize * HEADER_BYTES)?;

        let receive_doorbell = modern
            .setup_queue(RECEIVE_QUEUE, Ring::queue(&receive_memory, receive_size))
            .map_err(Error::reason)?;
        let transmit_doorbell = modern
            .setup_queue(TRANSMIT_QUEUE, Ring::queue(&transmit_memory, transmit_size))
            .map_err(Error::reason)?;
        let receive = Ring::new(&receive_memory, receive_size, receive_doorbell);
        let transmit = Ring::new(&transmit_memory, transmit_size, transmit_doorbell);

        let mut nic = Self {
            modern,
            receive,
            transmit,
            headers,
            pool,
            mac,
            status,
            receive_generation: [1; RECEIVE_CHAINS as usize],
            transmit_slot: [SlotRef {
                slot: 0,
                generation: 0,
            }; TRANSMIT_CHAINS as usize],
            in_flight: 0,
            link_was_up: false,
        };
        for slot in 0..RECEIVE_CHAINS {
            nic.post_receive(slot);
        }
        nic.receive.doorbell.ring(RECEIVE_QUEUE);
        nic.modern.driver_ok();
        Ok(nic)
    }

    fn header_address(&self, chain: u32) -> u64 {
        self.headers.device + u64::from(chain) * HEADER_BYTES as u64
    }

    fn data_address(&self, slot: u32) -> u64 {
        self.pool.device + LAYOUT.offset(slot).unwrap_or(0)
    }

    /// Hands receive slot `slot` to the device: its header is written by the device, its frame
    /// lands in the pool slot.
    fn post_receive(&mut self, slot: u32) {
        let head = (2 * slot) as u16;
        let header = self.header_address(slot);
        let data = self.data_address(slot);
        self.receive.describe(
            head,
            header,
            HEADER_BYTES as u32,
            DESC_WRITE | DESC_NEXT,
            head + 1,
        );
        self.receive
            .describe(head + 1, data, LAYOUT.slot_bytes, DESC_WRITE, 0);
        self.receive.publish(head);
    }

    fn wait_link(&self) -> bool {
        if !self.status {
            return true;
        }
        self.modern.device.read16(CONFIG_STATUS) & LINK_UP != 0
    }
}

impl NicDriver for Nic {
    const NAME: &'static [u8] = b"virtionetd";
    const LAYOUT: Layout = LAYOUT;
    const GRANT: u32 = CAPABILITY_DT_REGION_1;

    fn open(kernel: &mut Kernel, grant: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        Self::attach(kernel, grant)
    }

    fn wake_source(kernel: &mut Kernel, _grant: &CapabilityHandle) -> Option<WakeSource> {
        let authority = require(kernel, CAPABILITY_DT_IRQ_1);
        let mut interrupt = CapabilityHandle::empty();
        (kernel
            .device_tree_interrupt_open(&authority, &mut interrupt)
            .status
            == 0)
            .then_some(WakeSource::Interrupt(interrupt))
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn pool(&self) -> CapabilityHandle {
        self.pool.object
    }

    fn await_link(&mut self, kernel: &mut Kernel) -> bool {
        for _ in 0..LINK_POLLS {
            if self.wait_link() {
                return true;
            }
            kernel.wait_ms(1);
        }
        false
    }

    fn link_up(&self) -> bool {
        self.wait_link()
    }

    fn megabits(&self) -> u32 {
        if self.wait_link() { 1000 } else { 0 }
    }

    fn link_changed(&mut self) -> Option<bool> {
        let up = self.wait_link();
        (up != self.link_was_up).then(|| {
            self.link_was_up = up;
            up
        })
    }

    fn acknowledge(&mut self) {
        self.modern.acknowledge();
    }

    fn reap_received(&mut self, out: &mut [Frame]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let Some((head, length)) = self.receive.reap() else {
                break;
            };
            let slot = u32::from(head / 2);
            if slot >= RECEIVE_CHAINS || head % 2 != 0 {
                continue;
            }
            let frame_bytes = length.checked_sub(HEADER_BYTES as u32);
            if !frame_bytes.is_some_and(|bytes| bytes <= LAYOUT.slot_bytes) {
                self.post_receive(slot);
                continue;
            }
            out[count] = Frame {
                slot: SlotRef {
                    slot,
                    generation: self.receive_generation[slot as usize],
                },
                length: frame_bytes.unwrap_or(0) as u16,
            };
            count += 1;
        }
        self.receive.doorbell.ring(RECEIVE_QUEUE);
        count
    }

    fn repost(&mut self, slot: SlotRef) -> bool {
        if slot.slot >= RECEIVE_CHAINS {
            return false;
        }
        self.receive_generation[slot.slot as usize] = slot.generation;
        self.post_receive(slot.slot);
        self.receive.doorbell.ring(RECEIVE_QUEUE);
        true
    }

    fn transmit(&mut self, frame: Frame) -> bool {
        let slot = frame.slot.slot;
        if !(RECEIVE_CHAINS..LAYOUT.slots()).contains(&slot)
            || frame.length == 0
            || u32::from(frame.length) > LAYOUT.slot_bytes
            || self.in_flight == TRANSMIT_CHAINS
        {
            return false;
        }
        let chain = slot - RECEIVE_CHAINS;
        let head = (2 * chain) as u16;
        let header = self.header_address(RECEIVE_CHAINS + chain);
        // SAFETY: the header of this chain is `HEADER_BYTES` long inside the headers memory, and
        // no device owns it: the chain is free until its completion is reaped.
        unsafe {
            write_bytes(
                self.headers
                    .virtual_base
                    .add((RECEIVE_CHAINS + chain) as usize * HEADER_BYTES),
                0,
                HEADER_BYTES,
            )
        };
        let data = self.data_address(slot);
        self.transmit
            .describe(head, header, HEADER_BYTES as u32, DESC_NEXT, head + 1);
        self.transmit
            .describe(head + 1, data, u32::from(frame.length), 0, 0);
        self.transmit.publish(head);
        self.transmit_slot[chain as usize] = frame.slot;
        self.in_flight += 1;
        self.transmit.doorbell.ring(TRANSMIT_QUEUE);
        true
    }

    fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let Some((head, _)) = self.transmit.reap() else {
                break;
            };
            let chain = usize::from(head / 2);
            if chain >= TRANSMIT_CHAINS as usize {
                continue;
            }
            out[count] = self.transmit_slot[chain];
            count += 1;
            self.in_flight -= 1;
        }
        count
    }
}
