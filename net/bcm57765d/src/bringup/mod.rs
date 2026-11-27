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
mod tests;
