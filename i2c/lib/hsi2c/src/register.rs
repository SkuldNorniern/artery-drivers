pub const CTL: u32 = 0x00;
pub const USI_CON: u32 = 0xC4;
/// Mode word of a USI v2 block's configuration register, selecting I2C as its protocol.
pub const USI_MODE_I2C: u32 = 1 << 2;
pub const FIFO_CTL: u32 = 0x04;
pub const TRAILIG_CTL: u32 = 0x08;
pub const INT_ENABLE: u32 = 0x20;
pub const INT_STATUS: u32 = 0x24;
pub const FIFO_STATUS: u32 = 0x30;
pub const TX_DATA: u32 = 0x34;
pub const RX_DATA: u32 = 0x38;
pub const CONF: u32 = 0x40;
pub const AUTO_CONF: u32 = 0x44;
pub const TRANS_STATUS: u32 = 0x50;
pub const TIMING_FS1: u32 = 0x60;
pub const TIMING_FS2: u32 = 0x64;
pub const TIMING_FS3: u32 = 0x68;
pub const TIMEOUT: u32 = 0x48;
pub const ADDR: u32 = 0x70;

pub const FUNC_MODE_I2C: u32 = 1 << 0;
pub const SW_RST: u32 = 1 << 31;
pub const MASTER: u32 = 1 << 3;
pub const RXCHON: u32 = 1 << 6;
pub const TXCHON: u32 = 1 << 7;

pub const RXFIFO_EN: u32 = 1 << 0;
pub const TXFIFO_EN: u32 = 1 << 1;
pub const RXFIFO_TRIGGER_SHIFT: u32 = 4;
pub const TXFIFO_TRIGGER_SHIFT: u32 = 16;

pub const TRAILING_COUNT: u32 = 0x00ff_ffff;

pub const TIMEOUT_EN: u32 = 1 << 31;

pub const AUTO_MODE: u32 = 1 << 31;
pub const MASTER_RUN: u32 = 1 << 31;
pub const AUTO_LEN_MASK: u32 = 0xffff;
pub const READ_WRITE: u32 = 1 << 16;
pub const STOP_AFTER_TRANS: u32 = 1 << 17;

pub const TX_FIFO_FULL: u32 = 1 << 7;
pub const RX_FIFO_EMPTY: u32 = 1 << 24;
pub const RX_FIFO_LEVEL_MASK: u32 = 0x7f << 16;
pub const RX_FIFO_LEVEL_SHIFT: u32 = 16;

/// Transfer events latch in INT_STATUS only while the same bit is set in INT_ENABLE, and are
/// cleared by writing them back. TRANS_STATUS holds the master state machine, not these events.
pub const TRANS_DONE: u32 = 1 << 7;
pub const TRANS_ABORT: u32 = 1 << 8;
pub const NO_DEV_ACK: u32 = 1 << 9;
pub const NO_DEV: u32 = 1 << 10;
pub const BUS_TIMEOUT: u32 = 1 << 11;
pub const TRANSFER_EVENTS: u32 = TRANS_DONE | TRANS_ABORT | NO_DEV_ACK | NO_DEV | BUS_TIMEOUT;

pub const ADDR_SHIFT: u32 = 10;

pub const FIFO_DEPTH: usize = 64;
pub const FS_TIMING: [u32; 3] = [0x01F0_FF00, 0x0300_03E0, 0x0021_0000];
