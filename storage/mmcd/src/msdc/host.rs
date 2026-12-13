//! Runs one SD command through the MSDC host and waits for the controller to finish it.
//!
//! Ownership: from the write of SDC_CMD until the completion interrupt is read, the controller owns
//! SDC_ARG, SDC_CMD, SDC_RESP*, the DMA registers and the data buffer named by them. The caller
//! owns nothing in that window. Synchronization: the controller raises its interrupt line while
//! an enabled status bit is set. The line is level triggered, so it stays up until the bits read
//! are written back, which clears them.

use super::regs::{
    BUS_WIDTH_4, CFG, CFG_RST, CMD_BLOCK_LEN_SHIFT, CMD_DATA_MULTI, CMD_DATA_SINGLE,
    CMD_DATA_WRITE, CMD_RSP_SHIFT, DMA_CTRL, DMA_SA, FIFOCS, FIFOCS_RXCNT, FIFOCS_TXCNT, INT,
    INT_CMD_ERRORS, INT_CMDRDY, INT_CMDTMO, INT_DATA_ERRORS, INT_DATCRCERR, INT_DATTMO,
    INT_RSPCRCERR, INT_XFER_COMPL, INTEN, RSP_NONE, RSP_R1, RSP_R1B, RSP_R2, RSP_R3, SDC_ARG,
    SDC_BLK_NUM, SDC_CFG, SDC_CFG_BUSWIDTH_SHIFT, SDC_CMD, SDC_RESP0, SDC_RESP1, SDC_RESP2,
    SDC_RESP3, SDC_STS, STS_CMDBUSY, STS_SDCBUSY,
};

/// The time one command may take to complete, the time a data phase may take, and the time a reset
/// may take to clear. Each is a clock deadline, not a count of polls.
pub const COMMAND_NS: u64 = 1_000_000_000;
pub const DATA_NS: u64 = 4_000_000_000;
pub const RESET_NS: u64 = 100_000_000;

const DMA_CTRL_START: u32 = 1 << 0;
const DMA_CTRL_STOP: u32 = 1 << 1;
/// R1 status bits 31 to 19. A card that refuses a command answers with one of them and moves no data.
const R1_ERRORS: u32 = 0xFFF8_0000;

/// The controller and the bus, as the host sees them.
pub trait Port {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
    fn now_ns(&mut self) -> Option<u64>;
    /// Sleeps until the controller's interrupt or `timeout_ns`. False when the wait itself failed.
    fn wait(&mut self, timeout_ns: u64) -> bool;
    fn acknowledge(&mut self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A register access was refused, or a value does not fit the register it goes to.
    Refused,
    /// The controller or the card stayed busy past the deadline.
    Busy,
    /// No response, or a data phase that never completed, before the deadline.
    Timeout,
    /// The interrupt wait itself failed.
    Interrupt,
    /// A response or data block failed its CRC.
    Crc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    None,
    R1,
    R2,
    R3,
    /// R1 followed by a busy period on the data line.
    R1b,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub index: u8,
    pub argument: u32,
    pub response: Response,
}

/// One data phase by DMA. `device` is the bus address of the first block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Data {
    pub write: bool,
    pub device: u64,
    pub blocks: u32,
    pub block_len: u32,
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

fn now(port: &mut impl Port) -> Result<u64, Error> {
    port.now_ns().ok_or(Error::Refused)
}

/// Clears the controller and waits for the reset bit to clear.
pub fn reset(port: &mut impl Port) -> Result<(), Error> {
    let deadline = now(port)?.saturating_add(RESET_NS);
    put(port, CFG, CFG_RST)?;
    while get(port, CFG)? & CFG_RST != 0 {
        if now(port)? >= deadline {
            return Err(Error::Timeout);
        }
    }
    Ok(())
}

/// Selects the data bus width. Four lines is the only width the driver uses.
pub fn set_bus_width_4(port: &mut impl Port) -> Result<(), Error> {
    let value = get(port, SDC_CFG)? & !(0x3 << SDC_CFG_BUSWIDTH_SHIFT);
    put(
        port,
        SDC_CFG,
        value | (BUS_WIDTH_4 << SDC_CFG_BUSWIDTH_SHIFT),
    )
}

/// Sends one command, with its data phase when `data` is given, and returns the response words. A
/// 128-bit response comes back as four words, most significant first, and other responses use the
/// first word only.
pub fn command(
    port: &mut impl Port,
    command: Command,
    data: Option<Data>,
) -> Result<[u32; 4], Error> {
    let deadline = now(port)?.saturating_add(if data.is_some() { DATA_NS } else { COMMAND_NS });
    if get(port, FIFOCS)? & (FIFOCS_RXCNT | FIFOCS_TXCNT) != 0 {
        return Err(Error::Busy);
    }
    wait_clear(port, SDC_STS, STS_CMDBUSY, deadline)?;
    put(port, INT, u32::MAX)?;
    let mut enabled = INT_CMD_ERRORS | INT_CMDRDY;
    let mut raw =
        (u32::from(command.index) & 0x3F) | (response_kind(command.response) << CMD_RSP_SHIFT);
    if let Some(data) = data {
        enabled |= INT_DATA_ERRORS | INT_XFER_COMPL;
        let device = u32::try_from(data.device).map_err(|_| Error::Refused)?;
        put(port, SDC_BLK_NUM, data.blocks)?;
        put(port, DMA_SA, device)?;
        put(port, DMA_CTRL, DMA_CTRL_START)?;
        raw |= if data.blocks > 1 {
            CMD_DATA_MULTI
        } else {
            CMD_DATA_SINGLE
        };
        if data.write {
            raw |= CMD_DATA_WRITE;
        }
        raw |= data.block_len << CMD_BLOCK_LEN_SHIFT;
    }
    put(port, INTEN, enabled)?;
    put(port, SDC_ARG, command.argument)?;
    put(port, SDC_CMD, raw)?;
    await_bits(port, deadline, INT_CMDRDY)?;
    let words = match command.response {
        Response::None => [0; 4],
        Response::R2 => [
            get(port, SDC_RESP3)?,
            get(port, SDC_RESP2)?,
            get(port, SDC_RESP1)?,
            get(port, SDC_RESP0)?,
        ],
        Response::R1 | Response::R3 | Response::R1b => [get(port, SDC_RESP0)?, 0, 0, 0],
    };
    if data.is_some() {
        put(port, DMA_CTRL, DMA_CTRL_STOP)?;
        if command.response == Response::R1 && words[0] & R1_ERRORS != 0 {
            return Ok(words);
        }
        await_bits(port, deadline, INT_XFER_COMPL)?;
    }
    if command.response == Response::R1b {
        wait_clear(port, SDC_STS, STS_SDCBUSY, deadline)?;
    }
    Ok(words)
}

fn response_kind(response: Response) -> u32 {
    match response {
        Response::None => RSP_NONE,
        Response::R1 => RSP_R1,
        Response::R2 => RSP_R2,
        Response::R3 => RSP_R3,
        Response::R1b => RSP_R1B,
    }
}

/// Waits until every bit of `wanted` is set in the interrupt status. Error bits end the wait at
/// once. Only the bits this wait acts on are written back to clear them, so a completion that
/// belongs to a later wait stays set for that wait.
fn await_bits(port: &mut impl Port, deadline: u64, wanted: u32) -> Result<(), Error> {
    loop {
        let left = deadline.saturating_sub(now(port)?);
        if !port.wait(left) || !port.acknowledge() {
            return Err(Error::Interrupt);
        }
        let status = get(port, INT)?;
        put(
            port,
            INT,
            status & (wanted | INT_CMD_ERRORS | INT_DATA_ERRORS),
        )?;
        if status & (INT_CMDTMO | INT_DATTMO) != 0 {
            return Err(Error::Timeout);
        }
        if status & (INT_RSPCRCERR | INT_DATCRCERR) != 0 {
            return Err(Error::Crc);
        }
        if status & wanted == wanted {
            return Ok(());
        }
        if now(port)? >= deadline {
            return Err(Error::Timeout);
        }
    }
}

fn wait_clear(port: &mut impl Port, offset: u32, bit: u32, deadline: u64) -> Result<(), Error> {
    while get(port, offset)? & bit != 0 {
        if now(port)? >= deadline {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
