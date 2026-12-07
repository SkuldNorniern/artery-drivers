use artery_abi::pci::CAPABILITY_PCI_FUNCTION;
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use bcm57765d::bringup::{self, Memory, Registers};
use bcm57765d::phy::Link;
use bcm57765d::regs::{
    MAILBOX_INTERRUPT, MAILBOX_RECEIVE_RETURN, MAILBOX_RECEIVE_STANDARD, MAILBOX_SEND_PRODUCER,
    STATUS_BLOCK_BYTES, STATUS_RETURN_PRODUCER, STATUS_SEND_CONSUMER,
};
use bcm57765d::ring::{
    self, Cursor, RECEIVE_DESCRIPTOR_BYTES, RETURN_RING, SEND_DESCRIPTOR_BYTES, SEND_RING,
    STANDARD_RING,
};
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
const COMMAND_MEMORY_AND_MASTER: u64 = (1 << 1) | (1 << 2);
const BAR: u64 = 0;
const BUFFER_BYTES: u32 = 1536;
const MTU_FRAME_BYTES: u32 = 1536;
const SEND_AT: usize = 0;
const STANDARD_AT: usize = SEND_AT + SEND_RING as usize * SEND_DESCRIPTOR_BYTES;
const RETURN_AT: usize = STANDARD_AT + STANDARD_RING as usize * RECEIVE_DESCRIPTOR_BYTES;
const STATUS_AT: usize = RETURN_AT + RETURN_RING as usize * RECEIVE_DESCRIPTOR_BYTES;
const RING_BYTES: usize = STATUS_AT + 4096;
const LINK_POLLS: u32 = 300;
const RESET_SETTLE_MS: u64 = 5;

struct Bar<'a> {
    registers: *mut u8,
    kernel: &'a mut Kernel,
}

impl Registers for Bar<'_> {
    fn read(&mut self, offset: usize) -> u32 {
        // SAFETY: `registers` maps BAR0, 64 KiB, and every offset used lies inside it.
        unsafe { self.registers.add(offset).cast::<u32>().read_volatile() }
    }

    fn write(&mut self, offset: usize, value: u32) {
        // SAFETY: as `read`.
        unsafe {
            self.registers
                .add(offset)
                .cast::<u32>()
                .write_volatile(value);
        }
    }

    fn pause(&mut self, milliseconds: u32) {
        self.kernel.wait_ms(u64::from(milliseconds));
    }
}

pub struct Nic {
    registers: *mut u8,
    rings: Dma,
    pool: Dma,
    mac: [u8; 6],
    link: Link,
    reported_up: bool,
    generation: [u32; 32],
    standard: Cursor,
    returns: Cursor,
    send: Cursor,
    send_reaped: u32,
    send_slot: [SlotRef; 16],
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
        let wanted = command.result | COMMAND_MEMORY_AND_MASTER;
        if command.status != 0 || kernel.pci_config_write(function, COMMAND, 2, wanted).status != 0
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
            registers: base as *mut u8,
            rings,
            pool,
            mac: [0; 6],
            link: Link::default(),
            reported_up: false,
            generation: [1; 32],
            standard: Cursor::new(STANDARD_RING),
            returns: Cursor::new(RETURN_RING),
            send: Cursor::new(SEND_RING),
            send_reaped: 0,
            send_slot: [SlotRef {
                slot: 0,
                generation: 0,
            }; 16],
        };
        nic.bring_up(kernel, function)?;
        Ok(nic)
    }

    fn bar<'a>(&self, kernel: &'a mut Kernel) -> Bar<'a> {
        Bar {
            registers: self.registers,
            kernel,
        }
    }

    fn bring_up(
        &mut self,
        kernel: &mut Kernel,
        function: &CapabilityHandle,
    ) -> Result<(), &'static [u8]> {
        let mut bar = self.bar(kernel);
        bringup::begin_reset(&mut bar);
        bar.kernel.wait_ms(RESET_SETTLE_MS);
        let command = bar.kernel.pci_config_read(function, COMMAND, 2);
        if command.status != 0
            || bar
                .kernel
                .pci_config_write(
                    function,
                    COMMAND,
                    2,
                    command.result | COMMAND_MEMORY_AND_MASTER,
                )
                .status
                != 0
        {
            return Err(b"bus mastering was refused after reset");
        }
        bringup::finish_reset(&mut bar).map_err(|_| &b"firmware did not answer the reset"[..])?;
        self.mac = bringup::read_mac(&mut bar).map_err(|_| &b"no valid station address"[..])?;
        let memory = Memory {
            send: self.rings.device + SEND_AT as u64,
            standard: self.rings.device + STANDARD_AT as u64,
            returns: self.rings.device + RETURN_AT as u64,
            status: self.rings.device + STATUS_AT as u64,
        };
        bringup::program_rings(&mut bar, &memory, BUFFER_BYTES);
        bringup::enable_datapath(&mut bar, MTU_FRAME_BYTES)
            .map_err(|_| &b"datapath did not start"[..])?;
        bringup::start_autonegotiation(&mut bar).map_err(|_| &b"phy did not answer"[..])?;
        for slot in 0..LAYOUT.receive_slots {
            self.post(slot);
        }
        fence(Ordering::SeqCst);
        let mut bar = self.bar(kernel);
        bar.write(MAILBOX_RECEIVE_STANDARD, self.standard.index());
        bringup::enable_interrupts(&mut bar);
        Ok(())
    }

    fn post(&mut self, slot: u32) {
        let mut raw = [0u8; RECEIVE_DESCRIPTOR_BYTES];
        let device = self.pool.device + u64::from(slot) * u64::from(LAYOUT.slot_bytes);
        ring::encode_receive(&mut raw, device, BUFFER_BYTES as u16, slot as u16);
        let at = STANDARD_AT + self.standard.index() as usize * RECEIVE_DESCRIPTOR_BYTES;
        // SAFETY: `at` lies inside the ring allocation and the device does not own this
        // descriptor until the producer mailbox moves past it.
        unsafe {
            self.rings
                .virtual_base
                .add(at)
                .copy_from_nonoverlapping(raw.as_ptr(), raw.len());
        }
        self.standard.advance();
    }

    fn status_u16(&self, offset: usize) -> u32 {
        debug_assert!(offset + 2 <= STATUS_BLOCK_BYTES);
        // SAFETY: the status block lies inside the ring allocation; the device updates it by DMA.
        u32::from(unsafe {
            self.rings
                .virtual_base
                .add(STATUS_AT + offset)
                .cast::<u16>()
                .read_volatile()
        })
    }

    fn write_mailbox(&self, offset: usize, value: u32) {
        // SAFETY: `registers` maps BAR0 and the mailbox offsets lie inside it.
        unsafe {
            self.registers
                .add(offset)
                .cast::<u32>()
                .write_volatile(value);
        }
    }
}

impl NicDriver for Nic {
    const NAME: &'static [u8] = b"bcm57765d";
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
        self.link.up
    }

    fn megabits(&self) -> u32 {
        self.link.megabits
    }

    fn await_link(&mut self, kernel: &mut Kernel) -> bool {
        for _ in 0..LINK_POLLS {
            let mut bar = self.bar(kernel);
            if let Ok(link) = bringup::poll_link(&mut bar)
                && link.up
            {
                bringup::apply_link(&mut bar, link);
                return true;
            }
            kernel.wait_ms(10);
        }
        false
    }

    fn link_changed(&mut self) -> Option<bool> {
        let up = self.link.up;
        (up != self.reported_up).then(|| {
            self.reported_up = up;
            up
        })
    }

    fn acknowledge(&mut self) {
        self.write_mailbox(MAILBOX_INTERRUPT, 0);
    }

    fn reap_received(&mut self, out: &mut [Frame]) -> usize {
        let producer = self.status_u16(STATUS_RETURN_PRODUCER) % RETURN_RING;
        fence(Ordering::Acquire);
        let mut count = 0;
        while count < out.len() && self.returns.pending(producer) != 0 {
            let at = RETURN_AT + self.returns.index() as usize * RECEIVE_DESCRIPTOR_BYTES;
            let mut raw = [0u8; RECEIVE_DESCRIPTOR_BYTES];
            // SAFETY: `at` lies inside the return ring, which the device filled up to `producer`.
            unsafe {
                raw.as_mut_ptr()
                    .copy_from_nonoverlapping(self.rings.virtual_base.add(at), raw.len());
            }
            self.returns.advance();
            if let Ok(done) = ring::decode_return(&raw)
                && u32::from(done.slot) < LAYOUT.receive_slots
            {
                out[count] = Frame {
                    slot: SlotRef {
                        slot: u32::from(done.slot),
                        generation: self.generation[done.slot as usize],
                    },
                    length: done.length,
                };
                count += 1;
            }
        }
        self.write_mailbox(MAILBOX_RECEIVE_RETURN, self.returns.index());
        count
    }

    fn repost(&mut self, slot: SlotRef) -> bool {
        if slot.slot >= LAYOUT.receive_slots {
            return false;
        }
        self.generation[slot.slot as usize] = slot.generation;
        self.post(slot.slot);
        fence(Ordering::SeqCst);
        self.write_mailbox(MAILBOX_RECEIVE_STANDARD, self.standard.index());
        true
    }

    fn transmit(&mut self, frame: Frame) -> bool {
        let slot = frame.slot.slot;
        let in_flight = (self.send.index() + SEND_RING - self.send_reaped) % SEND_RING;
        if slot < LAYOUT.receive_slots
            || slot >= LAYOUT.slots()
            || u32::from(frame.length) > LAYOUT.slot_bytes
            || frame.length == 0
            || in_flight >= LAYOUT.transmit_slots
            || self.send.is_full(self.send_reaped)
        {
            return false;
        }
        let device = self.pool.device + u64::from(slot) * u64::from(LAYOUT.slot_bytes);
        let mut raw = [0u8; SEND_DESCRIPTOR_BYTES];
        ring::encode_send(&mut raw, device, frame.length);
        let index = self.send.index();
        let at = SEND_AT + index as usize * SEND_DESCRIPTOR_BYTES;
        // SAFETY: `at` lies inside the send ring; the device does not own it until the mailbox moves.
        unsafe {
            self.rings
                .virtual_base
                .add(at)
                .copy_from_nonoverlapping(raw.as_ptr(), raw.len());
        }
        self.send_slot[(index % LAYOUT.transmit_slots) as usize] = frame.slot;
        self.send.advance();
        fence(Ordering::SeqCst);
        self.write_mailbox(MAILBOX_SEND_PRODUCER, self.send.index());
        true
    }

    fn reap_transmitted(&mut self, out: &mut [SlotRef]) -> usize {
        let consumed = self.status_u16(STATUS_SEND_CONSUMER) % SEND_RING;
        let mut count = 0;
        while count < out.len() && self.send_reaped != consumed {
            out[count] = self.send_slot[(self.send_reaped % LAYOUT.transmit_slots) as usize];
            count += 1;
            self.send_reaped = (self.send_reaped + 1) % SEND_RING;
        }
        count
    }
}
