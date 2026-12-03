use crate::phy::{self, Link};
use crate::regs::*;
use crate::ring::{RETURN_RING, SEND_RING, ring_rcb_flags, standard_rcb_flags};

pub trait Registers {
    fn read(&mut self, offset: usize) -> u32;
    fn write(&mut self, offset: usize, value: u32);
    fn pause(&mut self, milliseconds: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    FirmwareSilent,
    StationAddress,
    BufferManager,
    CoalescingStuck,
    PhyBusy,
    PhyFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    Running,
    Absent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub send: u64,
    pub standard: u64,
    pub returns: u64,
    pub status: u64,
}

const FIRMWARE_POLLS: u32 = 1000;
const ENGINE_POLLS: u32 = 200;
const MI_POLLS: u32 = 50;
const MISC_HOST: u32 =
    MISC_HOST_INDIRECT_ACCESS | MISC_HOST_CLOCK_REGISTER_RW | MISC_HOST_PCI_STATE_RW;
const MI_MODE_BASE: u32 = 0x000C_0000;
const GENERAL_MODE_BITS: u32 = GENERAL_MODE_HOST_SEND_RINGS
    | GENERAL_MODE_NO_FRAME_CRACKING
    | GENERAL_MODE_NO_PSEUDO_HEADER_CHECKSUM;
const COALESCE_RX_TICKS: u32 = 20;
const COALESCE_TX_TICKS: u32 = 72;
const COALESCE_RX_FRAMES: u32 = 5;
const COALESCE_TX_FRAMES: u32 = 53;

const ENGINES: [(usize, u32); 13] = [
    (DMA_COMPLETION_MODE, ENGINE_ENABLE),
    (WRITE_DMA_MODE, ENGINE_ENABLE),
    (READ_DMA_MODE, ENGINE_ENABLE),
    (
        RECEIVE_DATA_COMPLETION_MODE,
        ENGINE_ENABLE | ENGINE_ATTENTION,
    ),
    (MBUF_FREE_MODE, ENGINE_ENABLE),
    (SEND_DATA_COMPLETION_MODE, ENGINE_ENABLE),
    (SEND_BD_COMPLETION_MODE, ENGINE_ENABLE | ENGINE_ATTENTION),
    (RECEIVE_BD_INITIATOR_MODE, ENGINE_ENABLE | ENGINE_ATTENTION),
    (RECEIVE_DATA_BD_INITIATOR_MODE, ENGINE_ENABLE),
    (SEND_DATA_INITIATOR_MODE, ENGINE_ENABLE),
    (SEND_BD_INITIATOR_MODE, ENGINE_ENABLE | ENGINE_ATTENTION),
    (SEND_BD_SELECTOR_MODE, ENGINE_ENABLE | ENGINE_ATTENTION),
    (MAC_TX_MODE, ENGINE_ENABLE),
];

pub fn sram_write<R: Registers>(regs: &mut R, address: u32, value: u32) {
    regs.write(MEM_WIN_BASE, address);
    regs.write(MEM_WIN_DATA, value);
    regs.write(MEM_WIN_BASE, 0);
}

pub fn sram_read<R: Registers>(regs: &mut R, address: u32) -> u32 {
    regs.write(MEM_WIN_BASE, address);
    let value = regs.read(MEM_WIN_DATA);
    regs.write(MEM_WIN_BASE, 0);
    value
}

pub fn begin_reset<R: Registers>(regs: &mut R) {
    regs.write(MISC_HOST_CTRL, MISC_HOST | MISC_HOST_MASK_INTERRUPT);
    sram_write(regs, SRAM_FIRMWARE_MAILBOX, FIRMWARE_MAGIC);
    regs.write(
        GENERAL_MISC_CONFIG,
        GENERAL_CORE_CLOCK_RESET | GENERAL_PCIE_RESET_BIT,
    );
}

pub fn finish_reset<R: Registers>(regs: &mut R) -> Result<Firmware, Error> {
    regs.write(MISC_HOST_CTRL, MISC_HOST | MISC_HOST_MASK_INTERRUPT);
    regs.write(MEMORY_ARBITER_MODE, MEMORY_ARBITER_ENABLE);
    let mut firmware = None;
    for _ in 0..FIRMWARE_POLLS {
        if sram_read(regs, SRAM_FIRMWARE_MAILBOX) == !FIRMWARE_MAGIC {
            firmware = Some(Firmware::Running);
            break;
        }
        regs.pause(1);
    }
    let firmware = match firmware {
        Some(running) => running,
        None if sram_read(regs, SRAM_DATA_SIGNATURE) == FIRMWARE_MAGIC => {
            return Err(Error::FirmwareSilent);
        }
        None => Firmware::Absent,
    };
    regs.write(GENERAL_MODE, GENERAL_MODE_BITS);
    regs.write(MAC_MODE, 0);
    regs.write(MAC_MI_MODE, MI_MODE_BASE);
    Ok(firmware)
}

fn station_address(high: u32, low: u32) -> [u8; 6] {
    let high = high.to_be_bytes();
    let low = low.to_be_bytes();
    [high[2], high[3], low[0], low[1], low[2], low[3]]
}

fn is_station_address(address: &[u8; 6]) -> bool {
    *address != [0; 6] && address[0] & 1 == 0
}

pub fn read_mac<R: Registers>(regs: &mut R) -> Result<[u8; 6], Error> {
    let mailbox_high = sram_read(regs, SRAM_MAC_ADDRESS_HIGH);
    let mut address = [0; 6];
    if mailbox_high >> 16 == SRAM_MAC_MAILBOX_TAG {
        address = station_address(mailbox_high, sram_read(regs, SRAM_MAC_ADDRESS_LOW));
    }
    if !is_station_address(&address) {
        address = station_address(regs.read(MAC_ADDRESS_HIGH), regs.read(MAC_ADDRESS_LOW));
    }
    if is_station_address(&address) {
        Ok(address)
    } else {
        Err(Error::StationAddress)
    }
}

fn write_rcb<R: Registers>(regs: &mut R, base: u32, host: u64, flags: u32) {
    sram_write(regs, base + RCB_HOST_ADDRESS as u32, (host >> 32) as u32);
    sram_write(regs, base + RCB_HOST_ADDRESS as u32 + 4, host as u32);
    sram_write(regs, base + RCB_MAXLEN_FLAGS as u32, flags);
}

pub fn program_rings<R: Registers>(regs: &mut R, memory: &Memory, buffer_bytes: u32) {
    for index in 1..SEND_RCB_COUNT {
        let base = SRAM_SEND_RCB + index * RCB_BYTES;
        sram_write(regs, base + RCB_MAXLEN_FLAGS as u32, RCB_DISABLED);
    }
    for index in 1..RETURN_RCB_COUNT {
        let base = SRAM_RETURN_RCB + index * RCB_BYTES;
        sram_write(regs, base + RCB_MAXLEN_FLAGS as u32, RCB_DISABLED);
    }
    regs.write(MAILBOX_INTERRUPT, 1);
    regs.write(MAILBOX_SEND_PRODUCER, 0);
    regs.write(MAILBOX_RECEIVE_RETURN, 0);
    regs.write(HOST_COALESCING_STATUS_ADDRESS, (memory.status >> 32) as u32);
    regs.write(HOST_COALESCING_STATUS_ADDRESS + 4, memory.status as u32);
    write_rcb(regs, SRAM_SEND_RCB, memory.send, ring_rcb_flags(SEND_RING));
    write_rcb(
        regs,
        SRAM_RETURN_RCB,
        memory.returns,
        ring_rcb_flags(RETURN_RING),
    );
    regs.write(
        RECEIVE_STANDARD_RCB + RCB_HOST_ADDRESS,
        (memory.standard >> 32) as u32,
    );
    regs.write(
        RECEIVE_STANDARD_RCB + RCB_HOST_ADDRESS + 4,
        memory.standard as u32,
    );
    regs.write(
        RECEIVE_STANDARD_RCB + RCB_NIC_ADDRESS,
        SRAM_RECEIVE_DESCRIPTORS,
    );
    regs.write(
        RECEIVE_STANDARD_RCB + RCB_MAXLEN_FLAGS,
        standard_rcb_flags(buffer_bytes),
    );
}

fn await_enabled<R: Registers>(regs: &mut R, offset: usize) -> bool {
    for _ in 0..ENGINE_POLLS {
        if regs.read(offset) & ENGINE_ENABLE != 0 {
            return true;
        }
        regs.pause(1);
    }
    false
}

pub fn enable_datapath<R: Registers>(regs: &mut R, mtu: u32) -> Result<(), Error> {
    regs.write(BUFFER_MANAGER_MODE, ENGINE_ENABLE | ENGINE_ATTENTION);
    if !await_enabled(regs, BUFFER_MANAGER_MODE) {
        return Err(Error::BufferManager);
    }
    regs.write(MAC_RX_MTU, mtu);
    for word in 0..4 {
        regs.write(MAC_HASH + word * 4, 0);
    }
    regs.write(HOST_COALESCING_MODE, 0);
    let mut stopped = false;
    for _ in 0..ENGINE_POLLS {
        if regs.read(HOST_COALESCING_MODE) & ENGINE_ENABLE == 0 {
            stopped = true;
            break;
        }
        regs.pause(1);
    }
    if !stopped {
        return Err(Error::CoalescingStuck);
    }
    regs.write(HOST_COALESCING_RX_TICKS, COALESCE_RX_TICKS);
    regs.write(HOST_COALESCING_TX_TICKS, COALESCE_TX_TICKS);
    regs.write(HOST_COALESCING_RX_FRAMES, COALESCE_RX_FRAMES);
    regs.write(HOST_COALESCING_TX_FRAMES, COALESCE_TX_FRAMES);
    regs.write(HOST_COALESCING_MODE, ENGINE_ENABLE);
    regs.write(RECEIVE_COMPLETION_MODE, ENGINE_ENABLE | ENGINE_ATTENTION);
    regs.write(RECEIVE_LIST_PLACEMENT_MODE, ENGINE_ENABLE);
    regs.write(RECEIVE_LIST_SELECTOR_MODE, ENGINE_ENABLE | ENGINE_ATTENTION);
    regs.write(MAC_MODE, MAC_MODE_RX_STATISTICS | MAC_MODE_TX_STATISTICS);
    for (offset, mode) in ENGINES {
        regs.write(offset, mode);
    }
    regs.write(MAC_RX_MODE, ENGINE_ENABLE);
    Ok(())
}

pub fn enable_interrupts<R: Registers>(regs: &mut R) {
    regs.write(MISC_HOST_CTRL, MISC_HOST);
    regs.write(MAILBOX_INTERRUPT, 0);
}

fn mi_access<R: Registers>(regs: &mut R, command: u32) -> Result<u16, Error> {
    regs.write(MAC_MI_COM, command);
    for _ in 0..MI_POLLS {
        let word = regs.read(MAC_MI_COM);
        if !phy::is_busy(word) {
            return phy::result(word).ok_or(Error::PhyFailed);
        }
        regs.pause(1);
    }
    Err(Error::PhyBusy)
}

pub fn phy_read<R: Registers>(regs: &mut R, register: u32) -> Result<u16, Error> {
    mi_access(regs, phy::read_command(register))
}

pub fn phy_write<R: Registers>(regs: &mut R, register: u32, value: u16) -> Result<(), Error> {
    mi_access(regs, phy::write_command(register, value)).map(|_| ())
}

pub fn start_autonegotiation<R: Registers>(regs: &mut R) -> Result<(), Error> {
    phy_write(regs, phy::CONTROL, phy::CONTROL_RESET)?;
    for _ in 0..MI_POLLS {
        if phy_read(regs, phy::CONTROL)? & phy::CONTROL_RESET == 0 {
            break;
        }
        regs.pause(10);
    }
    phy_write(regs, phy::ADVERTISE, phy::ADVERTISE_ALL_COPPER)?;
    phy_write(regs, phy::GIGABIT_CONTROL, phy::ADVERTISE_GIGABIT)?;
    phy_write(
        regs,
        phy::CONTROL,
        phy::CONTROL_AUTONEGOTIATE | phy::CONTROL_RESTART,
    )
}

pub fn poll_link<R: Registers>(regs: &mut R) -> Result<Link, Error> {
    let _ = phy_read(regs, phy::STATUS)?;
    let status = phy_read(regs, phy::STATUS)?;
    let auxiliary = phy_read(regs, phy::AUXILIARY_STATUS)?;
    Ok(phy::link_of(status, auxiliary))
}

pub fn apply_link<R: Registers>(regs: &mut R, link: Link) {
    let mut mode = regs.read(MAC_MODE) & !(MAC_MODE_PORT_MASK | MAC_MODE_HALF_DUPLEX);
    mode |= if link.megabits >= 1000 {
        MAC_MODE_PORT_GMII
    } else {
        MAC_MODE_PORT_MII
    };
    if !link.full_duplex {
        mode |= MAC_MODE_HALF_DUPLEX;
    }
    regs.write(MAC_MODE, mode);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::vec::Vec;

    #[derive(Default)]
    struct Fake {
        writes: Vec<(usize, u32)>,
        registers: HashMap<usize, u32>,
        sram: HashMap<u32, u32>,
        window: u32,
        firmware_answers: bool,
        buffer_manager_sticks: bool,
        phy: HashMap<u32, u16>,
        phy_busy_reads: u32,
        pending: u32,
    }

    impl Fake {
        fn answering() -> Self {
            Self {
                firmware_answers: true,
                buffer_manager_sticks: true,
                ..Self::default()
            }
        }

        fn position(&self, offset: usize) -> Option<usize> {
            self.writes.iter().position(|(at, _)| *at == offset)
        }
    }

    impl Registers for Fake {
        fn read(&mut self, offset: usize) -> u32 {
            match offset {
                MEM_WIN_DATA => *self.sram.get(&self.window).unwrap_or(&0),
                MAC_MI_COM if self.phy_busy_reads > 0 => {
                    self.phy_busy_reads -= 1;
                    MI_COM_BUSY
                }
                MAC_MI_COM => self.pending,
                _ => *self.registers.get(&offset).unwrap_or(&0),
            }
        }

        fn write(&mut self, offset: usize, value: u32) {
            self.writes.push((offset, value));
            match offset {
                MEM_WIN_BASE => self.window = value,
                MEM_WIN_DATA => {
                    self.sram.insert(self.window, value);
                }
                GENERAL_MISC_CONFIG if value & GENERAL_CORE_CLOCK_RESET != 0 => {
                    if self.firmware_answers {
                        self.sram.insert(SRAM_FIRMWARE_MAILBOX, !FIRMWARE_MAGIC);
                    } else {
                        self.sram.remove(&SRAM_FIRMWARE_MAILBOX);
                    }
                }
                BUFFER_MANAGER_MODE => {
                    if self.buffer_manager_sticks {
                        self.registers.insert(offset, value);
                    }
                }
                MAC_MI_COM => {
                    let register = (value >> MI_COM_REGISTER_SHIFT) & 0x1F;
                    if value & MI_COM_READ != 0 {
                        let data = u32::from(*self.phy.get(&register).unwrap_or(&0));
                        self.pending = data;
                    } else {
                        self.phy.insert(register, (value & MI_COM_DATA_MASK) as u16);
                        self.pending = 0;
                    }
                }
                _ => {
                    self.registers.insert(offset, value);
                }
            }
        }

        fn pause(&mut self, _: u32) {}
    }

    #[test]
    fn bring_up_writes_the_firmware_signature_before_the_core_clock_reset() {
        let mut fake = Fake::answering();
        begin_reset(&mut fake);
        let signature = fake
            .writes
            .iter()
            .position(|(at, value)| *at == MEM_WIN_DATA && *value == FIRMWARE_MAGIC)
            .unwrap();
        let reset = fake.position(GENERAL_MISC_CONFIG).unwrap();
        assert!(signature < reset);
    }

    #[test]
    fn a_part_without_bootcode_finishes_reset_as_firmware_absent() {
        let mut fake = Fake::default();
        begin_reset(&mut fake);
        assert_eq!(finish_reset(&mut fake), Ok(Firmware::Absent));
        assert_eq!(fake.registers[&MAC_MODE], 0);
    }

    #[test]
    fn bootcode_that_writes_back_the_inverted_signature_reports_firmware_running() {
        let mut fake = Fake::answering();
        begin_reset(&mut fake);
        assert_eq!(finish_reset(&mut fake), Ok(Firmware::Running));
    }

    #[test]
    fn bootcode_that_ran_and_then_stayed_silent_fails_the_reset() {
        let mut fake = Fake::default();
        begin_reset(&mut fake);
        fake.sram.insert(SRAM_DATA_SIGNATURE, FIRMWARE_MAGIC);
        assert_eq!(finish_reset(&mut fake), Err(Error::FirmwareSilent));
    }

    #[test]
    fn bring_up_enables_the_memory_arbiter_before_polling_the_firmware_mailbox() {
        let mut fake = Fake::answering();
        begin_reset(&mut fake);
        fake.writes.clear();
        finish_reset(&mut fake).unwrap();
        assert_eq!(fake.writes[1], (MEMORY_ARBITER_MODE, MEMORY_ARBITER_ENABLE));
        assert_eq!(fake.registers[&MAC_MODE], 0);
    }

    #[test]
    fn station_address_registers_are_read_most_significant_byte_first() {
        let mut fake = Fake::default();
        fake.registers.insert(MAC_ADDRESS_HIGH, 0x0000_0204);
        fake.registers.insert(MAC_ADDRESS_LOW, 0x0608_0A0C);
        assert_eq!(read_mac(&mut fake), Ok([2, 4, 6, 8, 10, 12]));
    }

    #[test]
    fn a_tagged_bootcode_mailbox_address_takes_precedence_over_the_mac_registers() {
        let mut fake = Fake::default();
        fake.sram.insert(SRAM_MAC_ADDRESS_HIGH, 0x484B_0204);
        fake.sram.insert(SRAM_MAC_ADDRESS_LOW, 0x0608_0A0C);
        fake.registers.insert(MAC_ADDRESS_HIGH, 0x0000_0E00);
        fake.registers.insert(MAC_ADDRESS_LOW, 0x1234_5678);
        assert_eq!(read_mac(&mut fake), Ok([2, 4, 6, 8, 10, 12]));
    }

    #[test]
    fn an_all_zero_station_address_is_refused() {
        let mut fake = Fake::default();
        assert_eq!(read_mac(&mut fake), Err(Error::StationAddress));
    }

    #[test]
    fn a_multicast_station_address_is_refused() {
        let mut fake = Fake::default();
        fake.registers.insert(MAC_ADDRESS_HIGH, 0x0000_0104);
        fake.registers.insert(MAC_ADDRESS_LOW, 0x0608_0A0C);
        assert_eq!(read_mac(&mut fake), Err(Error::StationAddress));
    }

    #[test]
    fn ring_programming_disables_unused_control_blocks_and_describes_each_ring() {
        let mut fake = Fake::default();
        let memory = Memory {
            send: 0x1_0000_1000,
            standard: 0x2000,
            returns: 0x3000,
            status: 0x4000,
        };
        program_rings(&mut fake, &memory, 1536);
        assert_eq!(
            fake.sram[&(SRAM_SEND_RCB + RCB_BYTES + RCB_MAXLEN_FLAGS as u32)],
            RCB_DISABLED
        );
        assert_eq!(
            fake.sram[&(SRAM_RETURN_RCB + 3 * RCB_BYTES + RCB_MAXLEN_FLAGS as u32)],
            RCB_DISABLED
        );
        assert_eq!(fake.sram[&SRAM_SEND_RCB], 1);
        assert_eq!(fake.sram[&(SRAM_SEND_RCB + 4)], 0x1000);
        assert_eq!(
            fake.sram[&(SRAM_SEND_RCB + RCB_MAXLEN_FLAGS as u32)],
            SEND_RING << 16
        );
        assert_eq!(
            fake.registers[&(RECEIVE_STANDARD_RCB + RCB_MAXLEN_FLAGS)],
            (512 << 16) | (1536 << 2)
        );
        assert_eq!(
            fake.registers[&(HOST_COALESCING_STATUS_ADDRESS + 4)],
            0x4000
        );
    }

    #[test]
    fn bring_up_starts_the_buffer_manager_before_any_engine() {
        let mut fake = Fake::answering();
        enable_datapath(&mut fake, 1536).unwrap();
        let manager = fake.position(BUFFER_MANAGER_MODE).unwrap();
        for (offset, _) in ENGINES {
            assert!(manager < fake.position(offset).unwrap());
        }
        let transmit = fake.position(MAC_TX_MODE).unwrap();
        let receive = fake.position(MAC_RX_MODE).unwrap();
        assert!(transmit < receive);
    }

    #[test]
    fn a_buffer_manager_that_never_starts_fails_the_bring_up() {
        let mut fake = Fake::default();
        assert_eq!(enable_datapath(&mut fake, 1536), Err(Error::BufferManager));
    }

    #[test]
    fn phy_read_waits_out_a_busy_management_interface() {
        let mut fake = Fake {
            phy_busy_reads: 3,
            ..Fake::default()
        };
        fake.phy.insert(phy::STATUS, 0x786D);
        assert_eq!(phy_read(&mut fake, phy::STATUS), Ok(0x786D));
    }

    #[test]
    fn a_management_interface_that_never_clears_busy_is_reported() {
        let mut fake = Fake {
            phy_busy_reads: u32::MAX,
            ..Fake::default()
        };
        assert_eq!(phy_read(&mut fake, phy::STATUS), Err(Error::PhyBusy));
    }

    #[test]
    fn autonegotiation_advertises_gigabit_and_restarts() {
        let mut fake = Fake::default();
        start_autonegotiation(&mut fake).unwrap();
        assert_eq!(fake.phy[&phy::GIGABIT_CONTROL], phy::ADVERTISE_GIGABIT);
        assert_eq!(
            fake.phy[&phy::CONTROL],
            phy::CONTROL_AUTONEGOTIATE | phy::CONTROL_RESTART
        );
    }

    #[test]
    fn gigabit_full_duplex_selects_the_gigabit_port_mode() {
        let mut fake = Fake::default();
        apply_link(
            &mut fake,
            Link {
                up: true,
                megabits: 1000,
                full_duplex: true,
            },
        );
        assert_eq!(fake.registers[&MAC_MODE], MAC_MODE_PORT_GMII);
    }

    #[test]
    fn half_duplex_at_a_hundred_megabits_selects_mii_and_half_duplex() {
        let mut fake = Fake::default();
        apply_link(
            &mut fake,
            Link {
                up: true,
                megabits: 100,
                full_duplex: false,
            },
        );
        assert_eq!(
            fake.registers[&MAC_MODE],
            MAC_MODE_PORT_MII | MAC_MODE_HALF_DUPLEX
        );
    }
}
