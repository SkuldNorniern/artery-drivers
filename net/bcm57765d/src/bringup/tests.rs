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
fn the_firmware_signature_is_written_before_the_core_clock_is_reset() {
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
fn a_part_without_bootcode_completes_the_reset_without_firmware() {
    let mut fake = Fake::default();
    begin_reset(&mut fake);
    assert_eq!(finish_reset(&mut fake), Ok(Firmware::Absent));
    assert_eq!(fake.registers[&MAC_MODE], 0);
}

#[test]
fn bootcode_that_answers_the_mailbox_reports_firmware_running() {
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
fn memory_arbitration_is_enabled_before_the_firmware_mailbox_is_polled() {
    let mut fake = Fake::answering();
    begin_reset(&mut fake);
    fake.writes.clear();
    finish_reset(&mut fake).unwrap();
    assert_eq!(fake.writes[1], (MEMORY_ARBITER_MODE, MEMORY_ARBITER_ENABLE));
    assert_eq!(fake.registers[&MAC_MODE], 0);
}

#[test]
fn the_station_address_is_read_most_significant_byte_first() {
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
fn the_buffer_manager_is_running_before_any_engine_is_enabled() {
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
fn a_buffer_manager_that_stays_off_fails_the_bring_up() {
    let mut fake = Fake::default();
    assert_eq!(enable_datapath(&mut fake, 1536), Err(Error::BufferManager));
}

#[test]
fn management_reads_wait_out_a_busy_interface() {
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
