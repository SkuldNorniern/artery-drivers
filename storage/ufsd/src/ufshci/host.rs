//! Drives one command through the transfer request list: the controller's registers, the request
//! descriptor, the command descriptor and the interrupt wait that tells us it finished.
//!
//! Ownership: a list slot whose doorbell bit is set belongs to the controller until the bit clears.
//! A command that times out leaves its bit set, so the next command is refused rather than writing
//! into a descriptor the controller may still read.

use super::regs::{
    CAP, CAP_64_ADDRESSING, HCE, HCE_ENABLE, HCS, HCS_DEVICE_PRESENT, HCS_UCRDY, HCS_UTRL_READY,
    IE, IS, IS_ERRORS, IS_UCCS, IS_UTRCS, RUN, UIC_RESULT_MASK, UICCMD, UICCMDARG1, UICCMDARG2,
    UICCMDARG3, UTRLBA, UTRLBAU, UTRLDBR, UTRLRSR,
};
use super::scsi;
use super::upiu::{self, Response};

/// The time one command may take before the driver gives up on it.
pub const COMMAND_NS: u64 = 5_000_000_000;
/// The time the controller may take to stop its list before the base may be rewritten.
pub const STOP_NS: u64 = 100_000_000;

const SLOT: u32 = 0;
const DESCRIPTOR_BYTES: usize = 32;
const COMMAND_AT: usize = 0x400;
/// The response and PRDT offsets are counted from the command descriptor base. Each UPIU has a
/// 512-byte slot, so the response starts after the command UPIU's slot.
const RESPONSE_OFFSET: usize = 0x200;
const PRDT_OFFSET: usize = 0x400;
const PRDT_ENTRY_BYTES: usize = 16;
const COMMAND_BYTES: usize = PRDT_OFFSET + PRDT_ENTRY_BYTES;
const RESPONSE_AT: usize = COMMAND_AT + RESPONSE_OFFSET;
const PRDT_AT: usize = COMMAND_AT + PRDT_OFFSET;
const UPIU_SLOT_DWORDS: u32 = 128;
const CT_UFS_STORAGE: u32 = 0x1 << 28;
/// The data direction is the two-bit field at bits 25 and 26 of the first descriptor word.
const DD_TO_DEVICE: u32 = 0x1 << 25;
const DD_FROM_DEVICE: u32 = 0x2 << 25;
const OCS_MASK: u8 = 0x0F;
const OCS_INVALID: u32 = 0x0F;
const OCS_OFFSET: usize = 8;
/// UIC command opcode for DME_GET, the read of one local MIB attribute.
const UIC_CMD_DME_GET: u32 = 0x01;

/// The controller and the memory it reads and writes, as the host sees them.
pub trait Port {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
    fn now_ns(&mut self) -> Option<u64>;
    /// Sleeps until the controller's interrupt or `timeout_ns`. False when the wait itself failed.
    fn wait(&mut self, timeout_ns: u64) -> bool;
    fn acknowledge(&mut self) -> bool;
    /// The device address of the DMA memory and the memory itself. The controller reads the list
    /// and command descriptors from it and writes the response and the data into it.
    fn memory(&mut self) -> (u64, &mut [u8]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Refused,
    Busy,
    Timeout,
    Interrupt,
    Controller(u32),
    Ocs(u8),
    Response(Response),
    Malformed,
    /// The UIC command completed with this configuration result code.
    Uic(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    None,
    ToDevice,
    FromDevice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub cdb: [u8; 16],
    pub direction: Direction,
    /// Device address of the data, one physical segment of `len` bytes.
    pub data: u64,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub hce: u32,
    pub hcs: u32,
    pub cap: u32,
}

impl State {
    pub fn operational(&self) -> bool {
        let present = HCS_DEVICE_PRESENT | HCS_UTRL_READY;
        self.hce & HCE_ENABLE != 0 && self.hcs & present == present
    }
}

fn get(port: &mut impl Port, offset: u32) -> Result<u32, Error> {
    port.get(offset).ok_or(Error::Refused)
}

fn put(port: &mut impl Port, offset: u32, value: u32) -> Result<(), Error> {
    if port.put(offset, value) {
        Ok(())
    } else {
        Err(Error::Refused)
    }
}

pub fn state(port: &mut impl Port) -> Result<State, Error> {
    Ok(State {
        hce: get(port, HCE)?,
        hcs: get(port, HCS)?,
        cap: get(port, CAP)?,
    })
}

/// Points the controller at the list in the DMA memory and starts it. The list and command
/// descriptors must sit below 4 GiB unless the controller addresses 64 bits.
pub fn start(port: &mut impl Port) -> Result<(), Error> {
    let cap = get(port, CAP)?;
    let (base, memory) = port.memory();
    let end = base
        .checked_add((COMMAND_AT + COMMAND_BYTES) as u64)
        .ok_or(Error::Refused)?;
    if memory.len() < COMMAND_AT + COMMAND_BYTES {
        return Err(Error::Refused);
    }
    if cap & CAP_64_ADDRESSING == 0 && end > u64::from(u32::MAX) {
        return Err(Error::Refused);
    }
    if get(port, UTRLDBR)? & (1 << SLOT) != 0 {
        return Err(Error::Busy);
    }
    if get(port, UTRLRSR)? & RUN != 0 {
        put(port, UTRLRSR, 0)?;
        let deadline = now(port)?.saturating_add(STOP_NS);
        while get(port, UTRLRSR)? & RUN != 0 {
            if now(port)? >= deadline {
                return Err(Error::Timeout);
            }
        }
    }
    put(port, UTRLBA, base as u32)?;
    put(port, UTRLBAU, (base >> 32) as u32)?;
    put(port, IS, u32::MAX)?;
    put(port, IE, IS_UTRCS | IS_UCCS | IS_ERRORS)?;
    put(port, UTRLRSR, RUN)
}

fn now(port: &mut impl Port) -> Result<u64, Error> {
    port.now_ns().ok_or(Error::Refused)
}

/// Runs one command in list slot 0 and returns once the controller has completed it with a good
/// response. The response and the data are read back from the DMA memory before this returns.
pub fn execute(port: &mut impl Port, transfer: &Transfer) -> Result<(), Error> {
    if get(port, UTRLDBR)? & (1 << SLOT) != 0 {
        return Err(Error::Busy);
    }
    {
        let (base, memory) = port.memory();
        let area = memory
            .get_mut(..COMMAND_AT + COMMAND_BYTES)
            .ok_or(Error::Refused)?;
        let (list, command) = area.split_at_mut(COMMAND_AT);
        let command = &mut command[..COMMAND_BYTES];
        let flags = match transfer.direction {
            Direction::None => 0,
            Direction::ToDevice => upiu::FLAG_WRITE,
            Direction::FromDevice => upiu::FLAG_READ,
        };
        upiu::encode_command(command, 0, SLOT as u8, flags, transfer.len, &transfer.cdb);
        let prdt_entries = u16::from(transfer.len != 0);
        if prdt_entries != 0 {
            let entry = &mut command[PRDT_AT - COMMAND_AT..][..PRDT_ENTRY_BYTES];
            entry[0..8].copy_from_slice(&transfer.data.to_le_bytes());
            entry[12..16].copy_from_slice(&(transfer.len - 1).to_le_bytes());
        }
        write_request(
            &mut list[..DESCRIPTOR_BYTES],
            base + COMMAND_AT as u64,
            transfer.direction,
            prdt_entries,
        );
    }
    put(port, UTRLDBR, 1 << SLOT)?;
    let deadline = now(port)?.saturating_add(COMMAND_NS);
    await_interrupt(port, deadline, |port, _| {
        Ok(get(port, UTRLDBR)? & (1 << SLOT) == 0)
    })?;
    let (_, memory) = port.memory();
    let ocs = memory[OCS_OFFSET] & OCS_MASK;
    if ocs != 0 {
        return Err(Error::Ocs(ocs));
    }
    let response = upiu::decode_response(&memory[RESPONSE_AT..RESPONSE_AT + upiu::LEN])
        .ok_or(Error::Malformed)?;
    if response.response != 0 || response.status != scsi::GOOD {
        return Err(Error::Response(response));
    }
    Ok(())
}

/// Sleeps on the controller interrupt until `done` holds for the interrupt status just read, or the
/// deadline passes. The status is written back, which clears the bits read (write one to clear), so
/// the level line drops once they are seen. A controller error ends the wait at once.
fn await_interrupt<P: Port>(
    port: &mut P,
    deadline: u64,
    done: impl Fn(&mut P, u32) -> Result<bool, Error>,
) -> Result<(), Error> {
    loop {
        let left = deadline.saturating_sub(now(port)?);
        if !port.wait(left) || !port.acknowledge() {
            return Err(Error::Interrupt);
        }
        let status = get(port, IS)?;
        put(port, IS, status)?;
        if status & IS_ERRORS != 0 {
            return Err(Error::Controller(status & IS_ERRORS));
        }
        if done(port, status)? {
            return Ok(());
        }
        if now(port)? >= deadline {
            return Err(Error::Timeout);
        }
    }
}

/// Reads one local MIB attribute with a DME_GET UIC command. The value comes back in the third
/// argument once the result code in the second is zero. A link that is down answers with a non-zero
/// result code.
pub fn dme_get(port: &mut impl Port, attribute: u16) -> Result<u32, Error> {
    let deadline = now(port)?.saturating_add(COMMAND_NS);
    while get(port, HCS)? & HCS_UCRDY == 0 {
        if now(port)? >= deadline {
            return Err(Error::Timeout);
        }
    }
    put(port, UICCMDARG1, u32::from(attribute) << 16)?;
    put(port, UICCMDARG2, 0)?;
    put(port, UICCMDARG3, 0)?;
    put(port, UICCMD, UIC_CMD_DME_GET)?;
    await_interrupt(port, deadline, |_, status| Ok(status & IS_UCCS != 0))?;
    let result = get(port, UICCMDARG2)? & UIC_RESULT_MASK;
    if result != 0 {
        return Err(Error::Uic(result as u8));
    }
    get(port, UICCMDARG3)
}

/// Fills the request descriptor of slot 0. Descriptor fields are little-endian; the UPIUs they
/// point at are big-endian.
fn write_request(utrd: &mut [u8], command: u64, direction: Direction, prdt_entries: u16) {
    let dd = match direction {
        Direction::None => 0,
        Direction::ToDevice => DD_TO_DEVICE,
        Direction::FromDevice => DD_FROM_DEVICE,
    };
    let words = [
        CT_UFS_STORAGE | dd,
        0,
        OCS_INVALID,
        0,
        command as u32,
        (command >> 32) as u32,
        UPIU_SLOT_DWORDS | (((RESPONSE_OFFSET / 4) as u32) << 16),
        u32::from(prdt_entries) | (((PRDT_OFFSET / 4) as u32) << 16),
    ];
    for (index, word) in words.into_iter().enumerate() {
        utrd[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::{COMMAND_NS, Direction, Error, Port, Transfer, dme_get, execute, write_request};
    use crate::ufshci::regs::{
        HCS, HCS_UCRDY, IS, IS_UCCS, IS_UTRCS, PA_RX_GEAR, UICCMD, UICCMDARG1, UICCMDARG2,
        UICCMDARG3, UTRLBA, UTRLDBR,
    };
    use crate::ufshci::scsi;
    use crate::ufshci::upiu::{self, RESPONSE};

    const BASE: u64 = 0x8000_0000;
    const DATA_AT: usize = 0x1000;
    const PATTERN: u8 = 0xA5;

    /// A controller that completes the command in slot 0 when its doorbell is rung, unless it is
    /// silent. Completion writes the response UPIU and the overall command status, clears the
    /// doorbell and raises the transfer completion bit, as the hardware does.
    struct Model {
        registers: [u32; 0x100 / 4],
        memory: Vec<u8>,
        clock: u64,
        ocs: u8,
        status: u8,
        silent: bool,
        uic_value: u32,
        uic_result: u8,
        uic_silent: bool,
        uic_argument: u32,
    }

    impl Model {
        fn new() -> Self {
            let mut registers = [0; 0x100 / 4];
            registers[HCS as usize / 4] = HCS_UCRDY;
            Self {
                registers,
                memory: vec![0; 0x2000],
                clock: 0,
                ocs: 0,
                status: 0,
                silent: false,
                uic_value: 0,
                uic_result: 0,
                uic_silent: false,
                uic_argument: 0,
            }
        }

        fn complete(&mut self) {
            let command = u64::from_le_bytes(self.memory[16..24].try_into().unwrap());
            let at = (command - BASE) as usize;
            let high_half = |descriptor_word: usize| {
                let bytes = [
                    self.memory[descriptor_word + 2],
                    self.memory[descriptor_word + 3],
                ];
                usize::from(u16::from_le_bytes(bytes)) * 4
            };
            let response = at + high_half(24);
            let prdt = at + high_half(28);
            let opcode = self.memory[at + 16];
            let data = u64::from_le_bytes(self.memory[prdt..prdt + 8].try_into().unwrap());
            let length = u32::from_le_bytes(self.memory[prdt + 12..prdt + 16].try_into().unwrap())
                as usize
                + 1;
            if opcode == 0x28 {
                let start = (data - BASE) as usize;
                self.memory[start..start + length].fill(PATTERN);
            }
            self.memory[response..response + 32].fill(0);
            self.memory[response] = RESPONSE;
            self.memory[response + 7] = self.status;
            self.memory[8] = self.ocs;
            self.registers[UTRLDBR as usize / 4] = 0;
            self.registers[IS as usize / 4] |= IS_UTRCS;
        }
    }

    impl Port for Model {
        fn get(&mut self, offset: u32) -> Option<u32> {
            self.registers.get(offset as usize / 4).copied()
        }

        fn put(&mut self, offset: u32, value: u32) -> bool {
            let Some(register) = self.registers.get_mut(offset as usize / 4) else {
                return false;
            };
            match offset {
                IS => *register &= !value,
                _ => *register = value,
            }
            if offset == UTRLDBR && value & 1 != 0 && !self.silent {
                self.complete();
            }
            if offset == UICCMD && !self.uic_silent {
                self.uic_argument = self.registers[UICCMDARG1 as usize / 4];
                self.registers[UICCMDARG2 as usize / 4] = u32::from(self.uic_result);
                self.registers[UICCMDARG3 as usize / 4] = self.uic_value;
                self.registers[IS as usize / 4] |= IS_UCCS;
            }
            true
        }

        /// Each read of the clock advances it, so a loop bounded by a deadline ends even when the
        /// model never changes the register it waits for.
        fn now_ns(&mut self) -> Option<u64> {
            self.clock += 1;
            Some(self.clock)
        }

        fn wait(&mut self, timeout_ns: u64) -> bool {
            self.clock += timeout_ns;
            true
        }

        fn acknowledge(&mut self) -> bool {
            true
        }

        fn memory(&mut self) -> (u64, &mut [u8]) {
            (BASE, &mut self.memory)
        }
    }

    fn read_transfer(blocks: u32) -> Transfer {
        Transfer {
            cdb: scsi::read(0, blocks),
            direction: Direction::FromDevice,
            data: BASE + DATA_AT as u64,
            len: blocks * 512,
        }
    }

    #[test]
    fn a_read_the_controller_completes_leaves_its_data_in_the_memory() {
        let mut model = Model::new();
        model.registers[UTRLBA as usize / 4] = BASE as u32;
        let result = execute(&mut model, &read_transfer(8));
        assert_eq!(result, Ok(()));
        assert!(
            model.memory[DATA_AT..DATA_AT + 4096]
                .iter()
                .all(|&byte| byte == PATTERN)
        );
    }

    #[test]
    fn an_overall_command_status_other_than_success_fails_the_command() {
        let mut model = Model::new();
        model.ocs = 0x05;
        assert_eq!(execute(&mut model, &read_transfer(1)), Err(Error::Ocs(5)));
    }

    #[test]
    fn a_command_the_controller_never_completes_fails_at_its_deadline() {
        let mut model = Model::new();
        model.silent = true;
        assert_eq!(execute(&mut model, &read_transfer(1)), Err(Error::Timeout));
        assert!(model.clock >= COMMAND_NS);
    }

    #[test]
    fn a_read10_command_upiu_carries_the_lun_tag_length_and_cdb_big_endian() {
        let mut out = [0u8; 32];
        upiu::encode_command(
            &mut out,
            0,
            0,
            upiu::FLAG_READ,
            4096,
            &scsi::read(0x1234, 8),
        );
        assert_eq!(out[0], upiu::COMMAND);
        assert_eq!(out[1], upiu::FLAG_READ);
        assert_eq!(out[12..16], 4096u32.to_be_bytes());
        assert_eq!(out[16], 0x28);
        assert_eq!(out[18..22], 0x1234u32.to_be_bytes());
        assert_eq!(out[23..25], 8u16.to_be_bytes());
    }

    #[test]
    fn a_request_descriptor_places_direction_type_and_offsets_at_the_standard_fields() {
        let mut to_device = [0u8; 32];
        write_request(&mut to_device, 0x1_0000_0400, Direction::ToDevice, 1);
        assert_eq!(
            u32::from_le_bytes(to_device[0..4].try_into().unwrap()),
            0x1000_0000 | 0x0200_0000
        );
        let mut from_device = [0u8; 32];
        write_request(&mut from_device, 0x1_0000_0400, Direction::FromDevice, 1);
        assert_eq!(
            u32::from_le_bytes(from_device[0..4].try_into().unwrap()),
            0x1000_0000 | 0x0400_0000
        );
        assert_eq!(from_device[8], 0x0F);
        assert_eq!(from_device[16..20], 0x400u32.to_le_bytes());
        assert_eq!(from_device[20..24], 1u32.to_le_bytes());
        assert_eq!(from_device[24..28], (128u32 | 128 << 16).to_le_bytes());
        assert_eq!(from_device[28..32], (1u32 | 256 << 16).to_le_bytes());
    }

    #[test]
    fn a_check_condition_status_in_the_response_fails_the_command() {
        let mut model = Model::new();
        model.status = 0x02;
        let result = execute(&mut model, &read_transfer(1));
        assert_eq!(
            result,
            Err(Error::Response(upiu::Response {
                response: 0,
                status: 0x02
            }))
        );
    }

    #[test]
    fn a_dme_get_returns_the_value_the_link_reports() {
        let mut model = Model::new();
        model.uic_value = 3;
        assert_eq!(dme_get(&mut model, PA_RX_GEAR), Ok(3));
    }

    #[test]
    fn a_dme_get_names_the_attribute_in_the_upper_half_of_the_first_argument() {
        let mut model = Model::new();
        assert_eq!(dme_get(&mut model, PA_RX_GEAR), Ok(0));
        assert_eq!(model.uic_argument, u32::from(PA_RX_GEAR) << 16);
    }

    #[test]
    fn a_dme_get_with_a_non_zero_result_code_is_refused() {
        let mut model = Model::new();
        model.uic_result = 1;
        assert_eq!(dme_get(&mut model, PA_RX_GEAR), Err(Error::Uic(1)));
    }

    #[test]
    fn a_uic_command_the_controller_never_completes_fails_at_its_deadline() {
        let mut model = Model::new();
        model.uic_silent = true;
        assert_eq!(dme_get(&mut model, PA_RX_GEAR), Err(Error::Timeout));
        assert!(model.clock >= COMMAND_NS);
    }
}
