//! The SD card protocol over the MSDC host: identification, the card's size, the bus width and
//! single-block reads and writes.
//!
//! Ownership: the card is one device on the bus, and this module holds only what identification
//! learned: the relative address and the addressing mode. It owns no memory. The caller owns the
//! DMA buffer and passes its bus address, which the host library hands to the controller for the
//! duration of one command.

pub mod csd;

use crate::msdc::host::{self, Command, Data, Port, Response};

pub const BLOCK_LEN: u32 = 512;
/// The time a card may take to leave its power-up busy state, counted from the first ACMD41.
pub const INIT_NS: u64 = 1_000_000_000;

const CMD8_CHECK: u32 = 0x1AA;
const OCR_VOLTAGE: u32 = 0x00FF_8000;
const OCR_HCS: u32 = 1 << 30;
const OCR_READY: u32 = 1 << 31;
/// The R1 status bits that name a failed command, bits 31 to 19.
const R1_ERRORS: u32 = 0xFFF8_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub rca: u16,
    /// Block addresses count blocks rather than bytes.
    pub high_capacity: bool,
    pub blocks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Host(host::Error),
    /// The card answered with an error status.
    CardStatus(u32),
    /// The card did not echo the voltage check of CMD8.
    Voltage,
    /// The CSD names a structure or size the driver does not parse.
    Csd,
    /// The block lies past the end of the card.
    Address,
}

impl From<host::Error> for Error {
    fn from(error: host::Error) -> Self {
        Self::Host(error)
    }
}

fn command(index: u8, argument: u32, response: Response) -> Command {
    Command {
        index,
        argument,
        response,
    }
}

fn check(status: u32) -> Result<(), Error> {
    if status & R1_ERRORS != 0 {
        Err(Error::CardStatus(status))
    } else {
        Ok(())
    }
}

fn now(port: &mut impl Port) -> Result<u64, Error> {
    port.now_ns().ok_or(Error::Host(host::Error::Refused))
}

/// Identifies the card in the slot and returns its address and size. A card that does not answer
/// CMD8 is taken as a version 1 card, and one that answers with another pattern is refused.
pub fn init(port: &mut impl Port) -> Result<Card, Error> {
    host::reset(port)?;
    host::command(port, command(0, 0, Response::None), None)?;
    let hcs = match host::command(port, command(8, CMD8_CHECK, Response::R1), None) {
        Ok(reply) if reply[0] & 0xFFF == CMD8_CHECK => OCR_HCS,
        Ok(_) => return Err(Error::Voltage),
        Err(host::Error::Timeout) => 0,
        Err(error) => return Err(error.into()),
    };
    let deadline = now(port)?.saturating_add(INIT_NS);
    let high_capacity = loop {
        check(host::command(port, command(55, 0, Response::R1), None)?[0])?;
        let ocr = host::command(port, command(41, OCR_VOLTAGE | hcs, Response::R3), None)?[0];
        if ocr & OCR_READY != 0 {
            break ocr & OCR_HCS != 0;
        }
        if now(port)? >= deadline {
            return Err(Error::Host(host::Error::Timeout));
        }
    };
    host::command(port, command(2, 0, Response::R2), None)?;
    let rca = (host::command(port, command(3, 0, Response::R1), None)?[0] >> 16) as u16;
    let csd = host::command(port, command(9, u32::from(rca) << 16, Response::R2), None)?;
    let size = csd::capacity(&csd)?;
    check(host::command(port, command(7, u32::from(rca) << 16, Response::R1b), None)?[0])?;
    check(host::command(port, command(55, u32::from(rca) << 16, Response::R1), None)?[0])?;
    check(host::command(port, command(6, 2, Response::R1), None)?[0])?;
    host::set_bus_width_4(port)?;
    if !high_capacity {
        check(host::command(port, command(16, BLOCK_LEN, Response::R1), None)?[0])?;
    }
    Ok(Card {
        rca,
        high_capacity,
        blocks: size.blocks,
    })
}

fn address(card: &Card, lba: u64) -> Result<u32, Error> {
    if lba >= card.blocks {
        return Err(Error::Address);
    }
    let argument = if card.high_capacity {
        lba
    } else {
        lba * u64::from(BLOCK_LEN)
    };
    u32::try_from(argument).map_err(|_| Error::Address)
}

/// Reads block `lba` into the DMA buffer at bus address `device`.
pub fn read_block(port: &mut impl Port, card: &Card, lba: u64, device: u64) -> Result<(), Error> {
    let argument = address(card, lba)?;
    let data = Data {
        write: false,
        device,
        blocks: 1,
        block_len: BLOCK_LEN,
    };
    check(host::command(port, command(17, argument, Response::R1), Some(data))?[0])
}

/// Writes the DMA buffer at bus address `device` to block `lba`.
pub fn write_block(port: &mut impl Port, card: &Card, lba: u64, device: u64) -> Result<(), Error> {
    let argument = address(card, lba)?;
    let data = Data {
        write: true,
        device,
        blocks: 1,
        block_len: BLOCK_LEN,
    };
    check(host::command(port, command(24, argument, Response::R1), Some(data))?[0])
}

#[cfg(test)]
mod tests {
    use super::{Card, Error, INIT_NS, init, read_block, write_block};
    use crate::msdc::host::{self, Command, Port};
    use crate::msdc::regs::{
        CFG, CFG_RST, CMD_DATA_MULTI, CMD_DATA_SINGLE, CMD_DATA_WRITE, DMA_CTRL, DMA_SA, INT,
        INT_CMDRDY, INT_CMDTMO, INT_RSPCRCERR, INT_XFER_COMPL, INTEN, SDC_ARG, SDC_CMD, SDC_RESP0,
        SDC_RESP1, SDC_RESP2, SDC_RESP3,
    };

    const BLOCKS: u64 = 4096;
    const BLOCK: usize = 512;
    /// The model's time for one command on the bus.
    const COMMAND_TICK_NS: u64 = 1_000_000;
    const ILLEGAL: u32 = 1 << 22;

    /// One SD card behind an MSDC host. A command is accepted when SDC_CMD is written, and the
    /// response and completion bits are set at once, as the controller does for a fast card.
    struct Model {
        registers: [u32; 0x100 / 4],
        clock: u64,
        memory: Vec<u8>,
        storage: Vec<u8>,
        version_two: bool,
        app: bool,
        remaining_busy_polls: u32,
        never_ready: bool,
        absent: bool,
        crc_next: bool,
        card_error: Option<u32>,
        commands: u32,
        csd: [u32; 4],
    }

    fn set_bits(csd: &mut [u32; 4], high: u32, low: u32, value: u32) {
        for (offset, bit) in (low..=high).enumerate() {
            let word = 3 - (bit / 32) as usize;
            let mask = 1u32 << (bit % 32);
            if (value >> offset) & 1 != 0 {
                csd[word] |= mask;
            }
        }
    }

    impl Model {
        fn new(version_two: bool) -> Self {
            let mut csd = [0u32; 4];
            if version_two {
                set_bits(&mut csd, 127, 126, 1);
                set_bits(&mut csd, 69, 48, (BLOCKS / 1024 - 1) as u32);
            } else {
                // Read block length 512, C_SIZE 255 and C_SIZE_MULT 2: (255 + 1) * 16 blocks.
                set_bits(&mut csd, 83, 80, 9);
                set_bits(&mut csd, 73, 62, 255);
                set_bits(&mut csd, 49, 47, 2);
            }
            Self {
                registers: [0; 0x100 / 4],
                clock: 0,
                memory: vec![0; 0x4000],
                storage: vec![0; BLOCKS as usize * BLOCK],
                version_two,
                app: false,
                remaining_busy_polls: 2,
                never_ready: false,
                absent: false,
                crc_next: false,
                card_error: None,
                commands: 0,
                csd,
            }
        }

        fn reply(&mut self, words: [u32; 4], long: bool) {
            if long {
                self.registers[SDC_RESP3 as usize / 4] = words[0];
                self.registers[SDC_RESP2 as usize / 4] = words[1];
                self.registers[SDC_RESP1 as usize / 4] = words[2];
                self.registers[SDC_RESP0 as usize / 4] = words[3];
            } else {
                self.registers[SDC_RESP0 as usize / 4] = words[0];
            }
        }

        fn issue(&mut self, raw: u32) {
            self.commands += 1;
            self.clock += COMMAND_TICK_NS;
            let opcode = raw & 0x3F;
            let argument = self.registers[SDC_ARG as usize / 4];
            let app = self.app;
            self.app = false;
            let int = &mut self.registers[INT as usize / 4];
            if self.absent {
                *int |= INT_CMDTMO;
                return;
            }
            let crc_error = self.crc_next;
            self.crc_next = false;
            if crc_error {
                *int |= INT_RSPCRCERR;
                return;
            }
            let mut long = false;
            let reply = match (app, opcode) {
                (false, 0) => Some(0),
                (false, 8) if self.version_two => Some(argument & 0xFFF),
                (false, 8) => {
                    self.registers[INT as usize / 4] |= INT_CMDTMO;
                    return;
                }
                (false, 55) => {
                    self.app = true;
                    Some(0x0120)
                }
                (true, 41) => {
                    self.remaining_busy_polls = self.remaining_busy_polls.saturating_sub(1);
                    let ready = !self.never_ready && self.remaining_busy_polls == 0;
                    let hcs = if self.version_two {
                        argument & (1 << 30)
                    } else {
                        0
                    };
                    let ocr = 0x00FF_8000 | hcs | if ready { 1 << 31 } else { 0 };
                    Some(ocr)
                }
                (false, 2) => {
                    long = true;
                    self.reply([1, 2, 3, 4], true);
                    None
                }
                (false, 3) => Some(0x1234 << 16 | 0x0500),
                (false, 9) => {
                    long = true;
                    self.reply(self.csd, true);
                    None
                }
                (false, 7) | (true, 6) | (false, 16) => Some(0x0900),
                (false, 17) | (false, 24) => {
                    if let Some(status) = self.card_error {
                        Some(status)
                    } else {
                        let address = if self.version_two {
                            argument
                        } else {
                            argument / 512
                        };
                        let lba = address as usize;
                        let device = self.registers[DMA_SA as usize / 4] as usize;
                        let bytes = lba * BLOCK..(lba + 1) * BLOCK;
                        if opcode == 17 {
                            let block = self.storage[bytes].to_vec();
                            self.memory[device..device + BLOCK].copy_from_slice(&block);
                        } else {
                            let block = self.memory[device..device + BLOCK].to_vec();
                            self.storage[bytes].copy_from_slice(&block);
                        }
                        self.registers[INT as usize / 4] |= INT_XFER_COMPL;
                        Some(0x0900)
                    }
                }
                _ => Some(ILLEGAL),
            };
            if let Some(status) = reply.filter(|_| !long) {
                self.reply([status, 0, 0, 0], false);
            }
            self.registers[INT as usize / 4] |= INT_CMDRDY;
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
                INT => *register &= !value,
                CFG => *register = value & !CFG_RST,
                SDC_CMD => {
                    self.registers[SDC_CMD as usize / 4] = value;
                    self.issue(value);
                }
                _ => *register = value,
            }
            true
        }

        fn now_ns(&mut self) -> Option<u64> {
            self.clock += 1;
            Some(self.clock)
        }

        fn wait(&mut self, timeout_ns: u64) -> bool {
            if self.registers[INT as usize / 4] & self.registers[INTEN as usize / 4] == 0 {
                self.clock += timeout_ns;
            }
            true
        }

        fn acknowledge(&mut self) -> bool {
            true
        }
    }

    fn identified(model: &mut Model) -> Card {
        init(model).expect("the card identifies")
    }

    #[test]
    fn a_version_two_card_is_identified_and_sized_from_its_csd() {
        let mut model = Model::new(true);
        let card = identified(&mut model);
        assert_eq!(
            card,
            Card {
                rca: 0x1234,
                high_capacity: true,
                blocks: BLOCKS
            }
        );
    }

    #[test]
    fn a_card_that_does_not_answer_cmd8_is_identified_as_a_version_one_card() {
        let mut model = Model::new(false);
        let card = identified(&mut model);
        assert_eq!(
            card,
            Card {
                rca: 0x1234,
                high_capacity: false,
                blocks: BLOCKS
            }
        );
    }

    #[test]
    fn a_card_that_never_leaves_its_busy_state_fails_init_at_the_deadline() {
        let mut model = Model::new(true);
        model.never_ready = true;
        assert_eq!(init(&mut model), Err(Error::Host(host::Error::Timeout)));
        assert!(model.clock >= INIT_NS);
    }

    #[test]
    fn a_missing_card_times_out_each_command() {
        let mut model = Model::new(true);
        model.absent = true;
        assert_eq!(init(&mut model), Err(Error::Host(host::Error::Timeout)));
    }

    #[test]
    fn a_response_crc_error_fails_the_command_as_a_crc_error() {
        let mut model = Model::new(true);
        model.crc_next = true;
        let result = host::command(
            &mut model,
            Command {
                index: 9,
                argument: 0x1234 << 16,
                response: host::Response::R2,
            },
            None,
        );
        assert_eq!(result, Err(host::Error::Crc));
    }

    #[test]
    fn a_block_written_then_read_comes_back_with_the_same_bytes() {
        let mut model = Model::new(true);
        let card = identified(&mut model);
        for (index, byte) in model.memory[..BLOCK].iter_mut().enumerate() {
            *byte = index as u8;
        }
        write_block(&mut model, &card, 7, 0).expect("write");
        model.memory[..BLOCK].fill(0);
        read_block(&mut model, &card, 7, 0).expect("read");
        assert!(
            model.memory[..BLOCK]
                .iter()
                .enumerate()
                .all(|(index, &byte)| byte == index as u8)
        );
    }

    #[test]
    fn a_version_one_card_reads_blocks_at_byte_addresses() {
        let mut model = Model::new(false);
        let card = identified(&mut model);
        model.storage[3 * BLOCK..4 * BLOCK].fill(0x5A);
        read_block(&mut model, &card, 3, 0).expect("read");
        assert!(model.memory[..BLOCK].iter().all(|&byte| byte == 0x5A));
    }

    #[test]
    fn a_block_past_the_end_of_the_card_is_refused_before_the_bus_is_used() {
        let mut model = Model::new(true);
        let card = identified(&mut model);
        let before = model.commands;
        assert_eq!(
            read_block(&mut model, &card, BLOCKS, 0),
            Err(Error::Address)
        );
        assert_eq!(model.commands, before);
    }

    #[test]
    fn a_card_error_status_on_a_read_is_reported_with_its_bits() {
        let mut model = Model::new(true);
        let card = identified(&mut model);
        model.card_error = Some(ILLEGAL);
        assert_eq!(
            read_block(&mut model, &card, 0, 0),
            Err(Error::CardStatus(ILLEGAL))
        );
    }

    #[test]
    fn a_data_command_names_its_block_count_and_read_direction_on_the_bus() {
        let mut model = Model::new(true);
        let card = identified(&mut model);
        read_block(&mut model, &card, 1, 0x100).expect("read");
        assert_eq!(model.registers[DMA_SA as usize / 4], 0x100);
        let raw = model.registers[SDC_CMD as usize / 4];
        assert_eq!(raw & CMD_DATA_SINGLE, CMD_DATA_SINGLE);
        assert_eq!(raw & CMD_DATA_MULTI, 0);
        assert_eq!(raw & CMD_DATA_WRITE, 0);
        assert_eq!(model.registers[DMA_CTRL as usize / 4] & 2, 2);
        assert_eq!(
            model.registers[INTEN as usize / 4] & INT_XFER_COMPL,
            INT_XFER_COMPL
        );
    }
}
