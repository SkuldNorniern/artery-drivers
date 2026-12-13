//! Register offsets of the MediaTek I2C host in the layout the MT6897 I2C controllers use: the
//! one the mainline `mt_i2c_regs_v3` table names, with the slave address at 0x94.

pub const DATA_PORT: u32 = 0x00;
pub const INTR_MASK: u32 = 0x08;
pub const INTR_STAT: u32 = 0x0c;
pub const CONTROL: u32 = 0x10;
pub const TRANSFER_LEN: u32 = 0x14;
pub const TRANSAC_LEN: u32 = 0x18;
pub const DELAY_LEN: u32 = 0x1c;
pub const TIMING: u32 = 0x20;
pub const START: u32 = 0x24;
pub const EXT_CONF: u32 = 0x28;
pub const IO_CONFIG: u32 = 0x34;
pub const FIFO_ADDR_CLR: u32 = 0x38;
pub const TRANSFER_LEN_AUX: u32 = 0x44;
pub const CLOCK_DIV: u32 = 0x48;
pub const SOFTRESET: u32 = 0x50;
pub const SLAVE_ADDR: u32 = 0x94;

/// Transaction events in INTR_STAT and INTR_MASK. Each is write-one-to-clear.
pub const TRANSAC_COMP: u32 = 1 << 0;
pub const ACKERR: u32 = 1 << 1;
pub const HS_NACKERR: u32 = 1 << 2;
pub const ARB_LOST: u32 = 1 << 3;
pub const EVENTS: u32 = TRANSAC_COMP | ACKERR | HS_NACKERR | ARB_LOST;

pub const TRANSAC_START: u32 = 1 << 0;
pub const CONTROL_RS: u32 = 1 << 1;
pub const CONTROL_CLK_EXT_EN: u32 = 1 << 3;
pub const CONTROL_ACKERR_DET_EN: u32 = 1 << 5;
pub const CONTROL_DIR_CHANGE: u32 = 1 << 4;
pub const SOFT_RST: u32 = 1 << 0;
pub const FIFO_ADDR_CLR_BIT: u32 = 1 << 0;
pub const IO_CONFIG_OPEN_DRAIN: u32 = 0x3;
pub const DELAY_LEN_VALUE: u32 = 0x2;
/// Start condition timing of the standard and fast modes, as the controller's extended
/// configuration word holds them.
pub const EXT_CONF_STANDARD: u32 = 0x8001;
pub const EXT_CONF_FAST: u32 = 0x1800;

/// Bytes the transmit and receive FIFO hold. A transfer longer than this is refused.
pub const FIFO_DEPTH: usize = 8;
