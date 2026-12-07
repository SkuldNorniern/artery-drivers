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

const RING_BYTES: usize = 4096;
const RECEIVE_RING: usize = 0;
const TRANSMIT_RING: usize = 1024;
const DESCRIPTOR_BYTES: usize = 16;
const COMMAND: u64 = 0x04;
const COMMAND_MASTER: u64 = 1 << 2;

const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const ICR: usize = 0x00C0;
const IMS: usize = 0x00D0;
const IMC: usize = 0x00D8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const RAL0: usize = 0x5400;
const RAH0: usize = 0x5404;
const MULTICAST_TABLE: usize = 0x5200;

const CTRL_SET_LINK_UP: u32 = 1 << 6;
const CTRL_RESET: u32 = 1 << 26;
const STATUS_LINK_UP: u32 = 1 << 1;
const STATUS_SPEED_SHIFT: u32 = 6;
const STATUS_SPEED_MASK: u32 = 0b11 << STATUS_SPEED_SHIFT;
const RCTL_ENABLE: u32 = 1 << 1;
const RCTL_BROADCAST: u32 = 1 << 15;
const RCTL_STRIP_CRC: u32 = 1 << 26;
const TCTL_ENABLE: u32 = 1 << 1;
const TCTL_PAD: u32 = 1 << 3;
const TCTL_TIMINGS: u32 = (0x0F << 4) | (0x40 << 12);
const TIPG_DEFAULT: u32 = 0x0060_200A;
const INTERRUPTS: u32 = (1 << 0) | (1 << 2) | (1 << 7);
const TRANSMIT_COMMAND: u64 = 0x0B << 24;
const DESCRIPTOR_DONE: u64 = 1 << 32;
const RESET_POLLS: u32 = 100;
const LINK_POLLS: u32 = 3000;
const BAR: u64 = 0;

pub struct Nic {
    registers: *mut u8,
    rings: Dma,
    pool: Dma,
    mac: [u8; 6],
    receive_generation: [u32; 32],
    receive_armed: u32,
    receive_tail: u32,
    next_receive: u32,
    transmit_tail: u32,
    transmit_reaped: u32,
    transmit_slot: [SlotRef; 16],
    link_was_up: bool,
}

impl Nic {
    fn attach(kernel: &mut Kernel, function: &CapabilityHandle) -> Result<Self, &'static [u8]> {
        let mut region = CapabilityHandle::empty();
        let mut base = 0u64;
        if kernel.pci_bar_region(function, BAR, &mut region).status != 0
            || kernel.region_map(&region, &mut base).status != 0
        {
            return Err(b"registers did not map");
        }
        let command = kernel.pci_config_read(function, COMMAND, 2);
        if command.status != 0
            || kernel
                .pci_config_write(function, COMMAND, 2, command.result | COMMAND_MASTER)
                .status
                != 0
        {
            return Err(b"bus mastering was refused");
        }
        let pool_bytes = (LAYOUT.bytes()) as usize;
        set_dma_budget(kernel, function, 0, RING_BYTES);
        set_dma_budget(kernel, function, 1, pool_bytes);
        let (Some(rings), Some(pool)) = (
            dma(kernel, function, 0, RING_BYTES),
            dma(kernel, function, 1, pool_bytes),
        ) else {
            return Err(b"dma memory was refused");
        };
        let mut nic = Self {
            registers: base as *mut u8,
            rings,
            pool,
            mac: [0; 6],
            receive_generation: [1; 32],
            receive_armed: u32::MAX,
            receive_tail: 0,
            next_receive: 0,
            transmit_tail: 0,
            transmit_reaped: 0,
            transmit_slot: [SlotRef {
                slot: 0,
                generation: 0,
            }; 16],
            link_was_up: false,
        };
        nic.reset(kernel)?;
        nic.program();
        Ok(nic)
    }

    fn read(&self, offset: usize) -> u32 {
        // SAFETY: `registers` maps BAR0, 128 KiB, and every offset used here lies inside it.
        unsafe { self.registers.add(offset).cast::<u32>().read_volatile() }
    }

    fn write(&self, offset: usize, value: u32) {
        // SAFETY: as `read`.
        unsafe {
            self.registers
                .add(offset)
                .cast::<u32>()
                .write_volatile(value);
        }
    }

    fn descriptor(&self, ring: usize, index: u32) -> *mut u64 {
        // SAFETY: both rings lie inside the 4 KiB ring allocation and `index` is below their size.
        unsafe {
            self.rings
                .virtual_base
                .add(ring + index as usize * DESCRIPTOR_BYTES)
                .cast::<u64>()
        }
    }

    fn reset(&mut self, kernel: &mut Kernel) -> Result<(), &'static [u8]> {
        self.write(IMC, u32::MAX);
        self.write(CTRL, self.read(CTRL) | CTRL_RESET);
        let mut polls = 0;
        while self.read(CTRL) & CTRL_RESET != 0 {
            polls += 1;
            if polls > RESET_POLLS {
                return Err(b"reset did not complete");
            }
            kernel.wait_ms(1);
        }
        self.write(IMC, u32::MAX);
        self.write(CTRL, self.read(CTRL) | CTRL_SET_LINK_UP);
        let low = self.read(RAL0).to_le_bytes();
        let high = self.read(RAH0).to_le_bytes();
        self.mac = [low[0], low[1], low[2], low[3], high[0], high[1]];
        Ok(())
    }

    fn program(&mut self) {
        for entry in 0..128 {
            self.write(MULTICAST_TABLE + entry * 4, 0);
        }
        for index in 0..LAYOUT.receive_slots {
            let address = self.pool.device + u64::from(index) * u64::from(LAYOUT.slot_bytes);
            let descriptor = self.descriptor(RECEIVE_RING, index);
            // SAFETY: `descriptor` addresses a receive descriptor inside the mapped ring.
            unsafe {
                descriptor.write_volatile(address);
                descriptor.add(1).write_volatile(0);
            }
        }
        let receive = self.rings.device + RECEIVE_RING as u64;
        self.write(RDBAL, receive as u32);
        self.write(RDBAL + 4, (receive >> 32) as u32);
        self.write(RDLEN, LAYOUT.receive_slots * DESCRIPTOR_BYTES as u32);
        self.write(RDH, 0);
        self.write(RDT, 0);
        let transmit = self.rings.device + TRANSMIT_RING as u64;
        self.write(TDBAL, transmit as u32);
        self.write(TDBAL + 4, (transmit >> 32) as u32);
        self.write(TDLEN, LAYOUT.transmit_slots * DESCRIPTOR_BYTES as u32);
        self.write(TDH, 0);
        self.write(TDT, 0);
        self.write(TIPG, TIPG_DEFAULT);
        self.write(TCTL, TCTL_ENABLE | TCTL_PAD | TCTL_TIMINGS);
        self.write(RCTL, RCTL_ENABLE | RCTL_BROADCAST | RCTL_STRIP_CRC);
        self.give_receive_slots();
        self.write(IMS, INTERRUPTS);
    }

    fn give_receive_slots(&mut self) {
        let size = LAYOUT.receive_slots;
        let head = self.read(RDH);
        while self.receive_armed & (1 << self.receive_tail) != 0
            && (self.receive_tail + 1) % size != head
        {
            self.receive_armed &= !(1 << self.receive_tail);
            self.receive_tail = (self.receive_tail + 1) % size;
        }
        fence(Ordering::SeqCst);
        self.write(RDT, self.receive_tail);
    }
}

impl NicDriver for Nic {
    const NAME: &'static [u8] = b"e1000d";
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
        self.read(STATUS) & STATUS_LINK_UP != 0
    }

    fn megabits(&self) -> u32 {
        let status = self.read(STATUS);
        if status & STATUS_LINK_UP == 0 {
            return 0;
        }
        match (status & STATUS_SPEED_MASK) >> STATUS_SPEED_SHIFT {
            0 => 10,
            1 => 100,
            _ => 1000,
        }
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
        let _ = self.read(ICR);
    }

    fn reap_received(&mut self, out: &mut [Frame]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let index = self.next_receive;
            let descriptor = self.descriptor(RECEIVE_RING, index);
            // SAFETY: as `descriptor`; the device writes status last, so a set done bit means the
            // length beside it is final.
            let word = unsafe { descriptor.add(1).read_volatile() };
            if word & DESCRIPTOR_DONE == 0 {
                break;
            }
            out[count] = Frame {
                slot: SlotRef {
                    slot: index,
                    generation: self.receive_generation[index as usize],
                },
                length: (word & 0xFFFF) as u16,
            };
            count += 1;
            self.next_receive = (index + 1) % LAYOUT.receive_slots;
        }
        count
    }

    fn repost(&mut self, slot: SlotRef) -> bool {
        if slot.slot >= LAYOUT.receive_slots {
            return false;
        }
        self.receive_generation[slot.slot as usize] = slot.generation;
        let descriptor = self.descriptor(RECEIVE_RING, slot.slot);
        // SAFETY: as `descriptor`; the device does not own this descriptor, its slot was returned.
        unsafe { descriptor.add(1).write_volatile(0) };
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
        let size = LAYOUT.transmit_slots;
        let index = self.transmit_tail;
        if (index + 1) % size == self.transmit_reaped {
            return false;
        }
        let address = self.pool.device + u64::from(slot) * u64::from(LAYOUT.slot_bytes);
        let descriptor = self.descriptor(TRANSMIT_RING, index);
        // SAFETY: as `descriptor`; the device does not own this descriptor until the tail moves.
        unsafe {
            descriptor.write_volatile(address);
            descriptor
                .add(1)
                .write_volatile(u64::from(frame.length) | TRANSMIT_COMMAND);
        }
        self.transmit_slot[index as usize] = frame.slot;
        self.transmit_tail = (index + 1) % size;
        fence(Ordering::SeqCst);
        self.write(TDT, self.transmit_tail);
        true
    }

    fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        let mut count = 0;
        while count < out.len() && self.transmit_reaped != self.transmit_tail {
            let index = self.transmit_reaped;
            let descriptor = self.descriptor(TRANSMIT_RING, index);
            // SAFETY: as `reap_received`.
            let word = unsafe { descriptor.add(1).read_volatile() };
            if word & DESCRIPTOR_DONE == 0 {
                break;
            }
            out[count] = self.transmit_slot[index as usize];
            count += 1;
            self.transmit_reaped = (index + 1) % LAYOUT.transmit_slots;
        }
        count
    }
}
