pub const CH_CFG: u32 = 0x00;
pub const CLK_CFG: u32 = 0x04;
pub const MODE_CFG: u32 = 0x08;
pub const SLAVE_SEL: u32 = 0x0C;
pub const INT_EN: u32 = 0x10;
pub const STATUS: u32 = 0x14;
pub const TX_DATA: u32 = 0x18;
pub const RX_DATA: u32 = 0x1C;
pub const PACKET_CNT: u32 = 0x20;

pub const CH_SW_RST: u32 = 1 << 5;
pub const CH_RXCH_ON: u32 = 1 << 1;
pub const CH_TXCH_ON: u32 = 1 << 0;

pub const SLAVE_SIG_INACT: u32 = 1 << 0;

pub const CLK_ENCLK: u32 = 1 << 8;
pub const CLK_PSR_MASK: u32 = 0xff;

pub const PACKET_CNT_EN: u32 = 1 << 16;
pub const PACKET_CNT_MASK: u32 = 0xffff;

pub const ST_TX_FIFORDY: u32 = 1 << 0;
pub const ST_RX_FIFORDY: u32 = 1 << 1;
