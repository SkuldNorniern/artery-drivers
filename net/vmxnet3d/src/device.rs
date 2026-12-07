use artery_abi::pci::CAPABILITY_PCI_FUNCTION;
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use core::sync::atomic::{Ordering, fence};
use nicport::driver::{Dma, Nic as NicDriver, dma, set_dma_budget};
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;

pub const LAYOUT: Layout = Layout {
    receive_slots: 32,
    transmit_slots: 16,
    slot_bytes: 2048,
};

const COMMAND: u64 = 0x04;
const COMMAND_MASTER: u64 = 1 << 2;
const BAR_DOORBELLS: u64 = 0;
const BAR_CONTROL: u64 = 1;

const REG_VRRS: usize = 0x00;
const REG_UVRS: usize = 0x08;
const REG_DSAL: usize = 0x10;
const REG_DSAH: usize = 0x18;
const REG_CMD: usize = 0x20;
const REG_MACL: usize = 0x28;
const REG_MACH: usize = 0x30;
const REG_ICR: usize = 0x38;
const REG_IMR: usize = 0x00;
const REG_TXPROD: usize = 0x600;
const REG_RXPROD: usize = 0x800;
const REG_RXPROD2: usize = 0xA00;

const CMD_ACTIVATE: u32 = 0xCAFE_0000;
const CMD_RESET: u32 = 0xCAFE_0002;
const CMD_UPDATE_RX_MODE: u32 = 0xCAFE_0003;
const CMD_GET_LINK: u32 = 0xF00D_0002;
const CMD_GET_MAC_LOW: u32 = 0xF00D_0003;
const CMD_GET_MAC_HIGH: u32 = 0xF00D_0004;

const REVISION_1: u32 = 1;
const SHARED_MAGIC: u32 = 0xBABE_FEE1;
const DRIVER_VERSION: u32 = 0x0100_0000;
const GUEST_BITS_64: u32 = 2;
const RX_UNICAST: u32 = 0x01;
const RX_BROADCAST: u32 = 0x04;
const INTERRUPTS_OFF: u32 = 1;
const RING_BYTES: usize = 16384;
const DESCRIPTOR_BYTES: usize = 16;
const RING_ENTRIES: usize = 32;
const TX_DATA_DESCRIPTOR_BYTES: u16 = 128;
const RX_COMPLETIONS: usize = 64;
const TX_GEN_SHIFT: u32 = 14;
const TX_EOP_AND_COMPLETION: u32 = (1 << 12) | (1 << 13);
const RX_GEN_SHIFT: u32 = 31;
const RX_END_OF_PACKET: u32 = 1 << 14;
const RX_ERROR: u32 = 1 << 14;
const RX_LENGTH_MASK: u32 = 0x3FFF;
const RX_QUEUE_SHIFT: u32 = 16;
const RX_QUEUE_MASK: u32 = 0x3FF;
const INDEX_MASK: u32 = 0xFFF;
const COMPLETION_POLLS: u32 = 100;
const LINK_POLLS: u32 = 3000;

const SHARED: usize = 0x0000;
const QUEUES: usize = 0x0400;
const TX_RING: usize = 0x0800;
const TX_COMPLETION: usize = 0x0A00;
const TX_DATA: usize = 0x0C00;
const RX_RING: usize = 0x1C00;
const RX_RING_BODY: usize = 0x1E00;
const RX_COMPLETION: usize = 0x2000;
const TX_QUEUE: usize = QUEUES;
const RX_QUEUE: usize = QUEUES + 256;
const TX_DATA_ENTRIES: u32 = 32;

const SHARED_VERSION: usize = SHARED + 8;
const SHARED_GUEST: usize = SHARED + 12;
const SHARED_REVISION_SUPPORT: usize = SHARED + 16;
const SHARED_UPT_SUPPORT: usize = SHARED + 20;
const SHARED_DRIVER_DATA: usize = SHARED + 32;
const SHARED_QUEUE_PA: usize = SHARED + 40;
const SHARED_QUEUE_LEN: usize = SHARED + 52;
const SHARED_MTU: usize = SHARED + 56;
const SHARED_RX_SEGMENTS: usize = SHARED + 60;
const SHARED_TX_QUEUES: usize = SHARED + 62;
const SHARED_RX_QUEUES: usize = SHARED + 63;
const SHARED_AUTO_MASK: usize = SHARED + 80;
const SHARED_INTERRUPTS: usize = SHARED + 81;
const SHARED_EVENT_INTERRUPT: usize = SHARED + 82;
const SHARED_INTERRUPT_CONTROL: usize = SHARED + 108;
const SHARED_RX_MODE: usize = SHARED + 120;

pub struct Nic {
    control: *mut u8,
    doorbells: *mut u8,
    rings: Dma,
    pool: Dma,
    mac: [u8; 6],
    receive_generation: [u32; RING_ENTRIES],
    receive_armed: u32,
    receive_fill: u32,
    receive_fill_generation: u32,
    receive_outstanding: u32,
    receive_complete: u32,
    receive_complete_generation: u32,
    transmit_fill: u32,
    transmit_generation: u32,
    transmit_reaped: u32,
    transmit_complete: u32,
    transmit_complete_generation: u32,
    transmit_slot: [SlotRef; RING_ENTRIES],
    link_was_up: bool,
}

fn map_bar(kernel: &mut Kernel, function: &CapabilityHandle, bar: u64) -> Option<*mut u8> {
    let mut region = CapabilityHandle::empty();
    let mut base = 0u64;
    if kernel.pci_bar_region(function, bar, &mut region).status != 0
        || kernel.region_map(&region, &mut base).status != 0
    {
        return None;
    }
    Some(base as *mut u8)
}

impl Nic {
    fn attach(kernel: &mut Kernel, function: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let (Some(doorbells), Some(control)) = (
            map_bar(kernel, function, BAR_DOORBELLS),
            map_bar(kernel, function, BAR_CONTROL),
        ) else {
            return Err(b"registers did not map");
        };
        let command = kernel.pci_config_read(function, COMMAND, 2);
        if command.status != 0
            || kernel
                .pci_config_write(function, COMMAND, 2, command.result | COMMAND_MASTER)
                .status
                != 0
        {
            return Err(b"bus mastering was refused");
        }
        set_dma_budget(kernel, function, 0, RING_BYTES);
        set_dma_budget(kernel, function, 1, LAYOUT.bytes() as usize);
        let (Some(rings), Some(pool)) = (
            dma(kernel, function, 0, RING_BYTES),
            dma(kernel, function, 1, LAYOUT.bytes() as usize),
        ) else {
            return Err(b"dma memory was refused");
        };
        let mut nic = Self {
            control,
            doorbells,
            rings,
            pool,
            mac: [0; 6],
            receive_generation: [1; RING_ENTRIES],
            receive_armed: u32::MAX,
            receive_fill: 0,
            receive_fill_generation: 1,
            receive_outstanding: 0,
            receive_complete: 0,
            receive_complete_generation: 1,
            transmit_fill: 0,
            transmit_generation: 1,
            transmit_reaped: 0,
            transmit_complete: 0,
            transmit_complete_generation: 1,
            transmit_slot: [SlotRef {
                slot: 0,
                generation: 0,
            }; RING_ENTRIES],
            link_was_up: false,
        };
        nic.select_revision()?;
        nic.control_write(REG_CMD, CMD_RESET);
        nic.read_mac();
        nic.clear_rings();
        nic.describe();
        nic.activate(kernel)?;
        Ok(nic)
    }

    fn control_read(&self, offset: usize) -> u32 {
        // SAFETY: `control` maps BAR1, 4 KiB, and every offset used here lies inside it.
        unsafe { self.control.add(offset).cast::<u32>().read_volatile() }
    }

    fn control_write(&self, offset: usize, value: u32) {
        // SAFETY: as `control_read`.
        unsafe { self.control.add(offset).cast::<u32>().write_volatile(value) };
    }

    fn doorbell(&self, offset: usize, value: u32) {
        // SAFETY: `doorbells` maps BAR0, 4 KiB, and every offset used here lies inside it.
        unsafe {
            self.doorbells
                .add(offset)
                .cast::<u32>()
                .write_volatile(value)
        };
    }

    fn command(&self, command: u32) -> u32 {
        self.control_write(REG_CMD, command);
        self.control_read(REG_CMD)
    }

    fn ring_word(&self, offset: usize) -> *mut u32 {
        // SAFETY: every offset used here is a multiple of four inside the 16 KiB ring allocation.
        unsafe { self.rings.virtual_base.add(offset).cast::<u32>() }
    }

    fn put32(&self, offset: usize, value: u32) {
        // SAFETY: `ring_word` yields an aligned word inside the mapped ring allocation.
        unsafe { self.ring_word(offset).write_volatile(value) };
    }

    fn put64(&self, offset: usize, value: u64) {
        self.put32(offset, value as u32);
        self.put32(offset + 4, (value >> 32) as u32);
    }

    fn put16(&self, offset: usize, value: u16) {
        // SAFETY: the offset is two-byte aligned and inside the mapped ring allocation.
        unsafe {
            self.rings
                .virtual_base
                .add(offset)
                .cast::<u16>()
                .write_volatile(value);
        }
    }

    fn put8(&self, offset: usize, value: u8) {
        // SAFETY: the offset is inside the mapped ring allocation.
        unsafe { self.rings.virtual_base.add(offset).write_volatile(value) };
    }

    fn get32(&self, offset: usize) -> u32 {
        // SAFETY: as `put32`.
        unsafe { self.ring_word(offset).read_volatile() }
    }

    fn select_revision(&self) -> Result<(), &'static [u8]> {
        if self.control_read(REG_VRRS) & REVISION_1 == 0
            || self.control_read(REG_UVRS) & REVISION_1 == 0
        {
            return Err(b"revision 1 is not offered");
        }
        self.control_write(REG_VRRS, REVISION_1);
        self.control_write(REG_UVRS, REVISION_1);
        Ok(())
    }

    fn read_mac(&mut self) {
        let low = self.command(CMD_GET_MAC_LOW).to_le_bytes();
        let high = self.command(CMD_GET_MAC_HIGH).to_le_bytes();
        self.mac = [low[0], low[1], low[2], low[3], high[0], high[1]];
    }

    fn clear_rings(&self) {
        for offset in (0..RING_BYTES).step_by(4) {
            self.put32(offset, 0);
        }
    }

    fn slot_address(&self, slot: u32) -> u64 {
        self.pool.device + u64::from(slot) * u64::from(LAYOUT.slot_bytes)
    }

    fn describe(&self) {
        let base = self.rings.device;
        let ring = |offset: usize| base + offset as u64;
        self.put32(SHARED, SHARED_MAGIC);
        self.put32(SHARED_VERSION, DRIVER_VERSION);
        self.put32(SHARED_GUEST, GUEST_BITS_64);
        self.put32(SHARED_REVISION_SUPPORT, 1);
        self.put32(SHARED_UPT_SUPPORT, 1);
        self.put64(SHARED_DRIVER_DATA, 0);
        self.put64(SHARED_QUEUE_PA, ring(QUEUES));
        self.put32(SHARED_QUEUE_LEN, 512);
        self.put32(SHARED_MTU, 1500);
        self.put16(SHARED_RX_SEGMENTS, 1);
        self.put8(SHARED_TX_QUEUES, 1);
        self.put8(SHARED_RX_QUEUES, 1);
        self.put8(SHARED_AUTO_MASK, 1);
        self.put8(SHARED_INTERRUPTS, 1);
        self.put8(SHARED_EVENT_INTERRUPT, 0);
        self.put32(SHARED_INTERRUPT_CONTROL, INTERRUPTS_OFF);

        self.put64(TX_QUEUE + 16, ring(TX_RING));
        self.put64(TX_QUEUE + 24, ring(TX_DATA));
        self.put64(TX_QUEUE + 32, ring(TX_COMPLETION));
        self.put64(TX_QUEUE + 40, u64::MAX);
        self.put32(TX_QUEUE + 56, RING_ENTRIES as u32);
        self.put32(TX_QUEUE + 60, TX_DATA_ENTRIES);
        self.put32(TX_QUEUE + 64, RING_ENTRIES as u32);
        self.put16(TX_QUEUE + 74, TX_DATA_DESCRIPTOR_BYTES);

        self.put64(RX_QUEUE + 16, ring(RX_RING));
        self.put64(RX_QUEUE + 24, ring(RX_RING_BODY));
        self.put64(RX_QUEUE + 32, ring(RX_COMPLETION));
        self.put64(RX_QUEUE + 40, u64::MAX);
        self.put32(RX_QUEUE + 56, RING_ENTRIES as u32);
        self.put32(RX_QUEUE + 60, RING_ENTRIES as u32);
        self.put32(RX_QUEUE + 64, RX_COMPLETIONS as u32);

        for slot in 0..RING_ENTRIES as u32 {
            let descriptor = RX_RING + slot as usize * DESCRIPTOR_BYTES;
            self.put64(descriptor, self.slot_address(slot));
        }
    }

    fn activate(&mut self, kernel: &mut Kernel) -> Result<(), &'static [u8]> {
        let base = self.rings.device;
        self.control_write(REG_DSAL, base as u32);
        self.control_write(REG_DSAH, (base >> 32) as u32);
        fence(Ordering::SeqCst);
        let mut polls = 0;
        while self.command(CMD_ACTIVATE) != 0 {
            polls += 1;
            if polls > COMPLETION_POLLS {
                return Err(b"activation was refused");
            }
            kernel.wait_ms(1);
        }
        self.give_receive_slots();
        self.doorbell(REG_RXPROD2, 0);
        self.put32(SHARED_RX_MODE, RX_UNICAST | RX_BROADCAST);
        self.control_write(REG_CMD, CMD_UPDATE_RX_MODE);
        self.control_write(
            REG_MACL,
            u32::from_le_bytes([self.mac[0], self.mac[1], self.mac[2], self.mac[3]]),
        );
        self.control_write(
            REG_MACH,
            u32::from(u16::from_le_bytes([self.mac[4], self.mac[5]])),
        );
        self.put32(SHARED_INTERRUPT_CONTROL, 0);
        self.doorbell(REG_IMR, 0);
        Ok(())
    }

    fn give_receive_slots(&mut self) {
        let last = RING_ENTRIES as u32 - 1;
        while self.receive_armed & (1 << self.receive_fill) != 0 && self.receive_outstanding < last
        {
            let index = self.receive_fill;
            self.receive_armed &= !(1 << index);
            let descriptor = RX_RING + index as usize * DESCRIPTOR_BYTES;
            fence(Ordering::SeqCst);
            self.put32(
                descriptor + 8,
                LAYOUT.slot_bytes | (self.receive_fill_generation << RX_GEN_SHIFT),
            );
            self.receive_outstanding += 1;
            self.receive_fill = (index + 1) % RING_ENTRIES as u32;
            if self.receive_fill == 0 {
                self.receive_fill_generation ^= 1;
            }
        }
        fence(Ordering::SeqCst);
        self.doorbell(REG_RXPROD, self.receive_fill);
    }
}

impl NicDriver for Nic {
    const NAME: &'static [u8] = b"vmxnet3d";
    const LAYOUT: Layout = LAYOUT;
    const GRANT: u32 = CAPABILITY_PCI_FUNCTION;

    fn open(kernel: &mut Kernel, function: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        Self::attach(kernel, function)
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn pool(&self) -> CapabilityHandle {
        self.pool.object
    }

    fn link_up(&self) -> bool {
        self.command(CMD_GET_LINK) & 1 != 0
    }

    fn megabits(&self) -> u32 {
        let link = self.command(CMD_GET_LINK);
        if link & 1 == 0 { 0 } else { link >> 16 }
    }

    fn await_link(&mut self, kernel: &mut Kernel) -> bool {
        for _ in 0..LINK_POLLS {
            if self.link_up() {
                return true;
            }
            kernel.wait_ms(1);
        }
        false
    }

    fn link_changed(&mut self) -> Option<bool> {
        let up = self.link_up();
        (up != self.link_was_up).then(|| {
            self.link_was_up = up;
            up
        })
    }

    fn acknowledge(&mut self) {
        let _ = self.control_read(REG_ICR);
        self.doorbell(REG_IMR, 0);
    }

    fn reap_received(&mut self, out: &mut [Frame]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let entry = RX_COMPLETION + self.receive_complete as usize * DESCRIPTOR_BYTES;
            let last = self.get32(entry + 12);
            if (last >> 31) != self.receive_complete_generation {
                break;
            }
            fence(Ordering::Acquire);
            let first = self.get32(entry);
            let length = self.get32(entry + 8);
            self.receive_complete = (self.receive_complete + 1) % RX_COMPLETIONS as u32;
            if self.receive_complete == 0 {
                self.receive_complete_generation ^= 1;
            }
            let index = first & INDEX_MASK;
            let queue = (first >> RX_QUEUE_SHIFT) & RX_QUEUE_MASK;
            if index >= RING_ENTRIES as u32 {
                continue;
            }
            self.receive_outstanding = self.receive_outstanding.saturating_sub(1);
            if queue != 0 || first & RX_END_OF_PACKET == 0 || length & RX_ERROR != 0 {
                self.receive_armed |= 1 << index;
                continue;
            }
            out[count] = Frame {
                slot: SlotRef {
                    slot: index,
                    generation: self.receive_generation[index as usize],
                },
                length: (length & RX_LENGTH_MASK) as u16,
            };
            count += 1;
        }
        self.give_receive_slots();
        count
    }

    fn repost(&mut self, slot: SlotRef) -> bool {
        if slot.slot >= LAYOUT.receive_slots {
            return false;
        }
        self.receive_generation[slot.slot as usize] = slot.generation;
        self.receive_armed |= 1 << slot.slot;
        self.give_receive_slots();
        true
    }

    fn transmit(&mut self, frame: Frame) -> bool {
        let slot = frame.slot.slot;
        if slot < LAYOUT.receive_slots
            || slot >= LAYOUT.slots()
            || u32::from(frame.length) > LAYOUT.slot_bytes
            || frame.length == 0
        {
            return false;
        }
        let index = self.transmit_fill;
        if (index + 1) % RING_ENTRIES as u32 == self.transmit_reaped {
            return false;
        }
        let descriptor = TX_RING + index as usize * DESCRIPTOR_BYTES;
        self.put64(descriptor, self.slot_address(slot));
        self.put32(descriptor + 12, TX_EOP_AND_COMPLETION);
        fence(Ordering::SeqCst);
        self.put32(
            descriptor + 8,
            u32::from(frame.length) | (self.transmit_generation << TX_GEN_SHIFT),
        );
        self.transmit_slot[index as usize] = frame.slot;
        self.transmit_fill = (index + 1) % RING_ENTRIES as u32;
        if self.transmit_fill == 0 {
            self.transmit_generation ^= 1;
        }
        fence(Ordering::SeqCst);
        self.doorbell(REG_TXPROD, self.transmit_fill);
        true
    }

    fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let entry = TX_COMPLETION + self.transmit_complete as usize * DESCRIPTOR_BYTES;
            let last = self.get32(entry + 12);
            if (last >> 31) != self.transmit_complete_generation {
                break;
            }
            fence(Ordering::Acquire);
            let index = self.get32(entry) & INDEX_MASK;
            self.transmit_complete = (self.transmit_complete + 1) % RING_ENTRIES as u32;
            if self.transmit_complete == 0 {
                self.transmit_complete_generation ^= 1;
            }
            if index >= RING_ENTRIES as u32 {
                continue;
            }
            out[count] = self.transmit_slot[index as usize];
            count += 1;
            self.transmit_reaped = (index + 1) % RING_ENTRIES as u32;
        }
        count
    }
}
