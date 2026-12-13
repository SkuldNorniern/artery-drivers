//! MSDC host register offsets and bits for the MT6897 SD host. Offsets and bit positions are the
//! register layout; the sequencing that uses them is written for this driver.

pub const CFG: u32 = 0x00;
pub const PS: u32 = 0x08;
pub const INT: u32 = 0x0C;
pub const INTEN: u32 = 0x10;
pub const FIFOCS: u32 = 0x14;
pub const SDC_CFG: u32 = 0x30;
pub const SDC_CMD: u32 = 0x34;
pub const SDC_ARG: u32 = 0x38;
pub const SDC_STS: u32 = 0x3C;
pub const SDC_RESP0: u32 = 0x40;
pub const SDC_RESP1: u32 = 0x44;
pub const SDC_RESP2: u32 = 0x48;
pub const SDC_RESP3: u32 = 0x4C;
pub const SDC_BLK_NUM: u32 = 0x50;
pub const DMA_SA: u32 = 0x90;
pub const DMA_CTRL: u32 = 0x98;

pub const CFG_RST: u32 = 1 << 2;
pub const CFG_PIO: u32 = 1 << 3;

pub const PS_CDSTS: u32 = 1 << 1;
pub const PS_WP: u32 = 1 << 31;

pub const INT_CMDRDY: u32 = 1 << 8;
pub const INT_CMDTMO: u32 = 1 << 9;
pub const INT_RSPCRCERR: u32 = 1 << 10;
pub const INT_XFER_COMPL: u32 = 1 << 12;
pub const INT_DATTMO: u32 = 1 << 14;
pub const INT_DATCRCERR: u32 = 1 << 15;
pub const INT_CMD_ERRORS: u32 = INT_CMDTMO | INT_RSPCRCERR;
pub const INT_DATA_ERRORS: u32 = INT_DATTMO | INT_DATCRCERR;

pub const FIFOCS_RXCNT: u32 = 0xFF;
pub const FIFOCS_TXCNT: u32 = 0xFF << 16;

pub const STS_CMDBUSY: u32 = 1 << 1;
pub const STS_SDCBUSY: u32 = 1 << 0;

/// SDC_CFG bus width field, bits 17..16. Value 1 selects four data lines.
pub const SDC_CFG_BUSWIDTH_SHIFT: u32 = 16;
pub const BUS_WIDTH_4: u32 = 1;

/// SDC_CMD fields. The opcode sits in bits 5..0 and the response kind in bits 9..7.
pub const CMD_RSP_SHIFT: u32 = 7;
pub const CMD_DATA_SINGLE: u32 = 1 << 11;
pub const CMD_DATA_MULTI: u32 = 1 << 12;
pub const CMD_DATA_WRITE: u32 = 1 << 13;
pub const CMD_BLOCK_LEN_SHIFT: u32 = 16;

/// The response kinds, as the SDC_CMD response field encodes them.
pub const RSP_NONE: u32 = 0;
pub const RSP_R1: u32 = 1;
pub const RSP_R2: u32 = 2;
pub const RSP_R3: u32 = 3;
pub const RSP_R1B: u32 = 7;
