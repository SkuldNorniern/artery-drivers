pub const MISC_HOST_CTRL: usize = 0x0068;
pub const MEM_WIN_BASE: usize = 0x007C;
pub const MEM_WIN_DATA: usize = 0x0084;

pub const MISC_HOST_MASK_INTERRUPT: u32 = 1 << 1;
pub const MISC_HOST_CLOCK_REGISTER_RW: u32 = 1 << 5;
pub const MISC_HOST_PCI_STATE_RW: u32 = 1 << 4;
pub const MISC_HOST_INDIRECT_ACCESS: u32 = 1 << 7;

pub const MAILBOX_INTERRUPT: usize = 0x0204;
pub const MAILBOX_RECEIVE_STANDARD: usize = 0x026C;
pub const MAILBOX_RECEIVE_RETURN: usize = 0x0284;
pub const MAILBOX_SEND_PRODUCER: usize = 0x0304;

pub const MAC_MODE: usize = 0x0400;
pub const MAC_STATUS: usize = 0x0404;
pub const MAC_ADDRESS_HIGH: usize = 0x0410;
pub const MAC_ADDRESS_LOW: usize = 0x0414;
pub const MAC_RX_MTU: usize = 0x043C;
pub const MAC_MI_COM: usize = 0x044C;
pub const MAC_MI_MODE: usize = 0x0454;
pub const MAC_TX_MODE: usize = 0x045C;
pub const MAC_RX_MODE: usize = 0x0468;
pub const MAC_HASH: usize = 0x0470;
pub const MAC_RECEIVE_RULES: usize = 0x0500;

pub const MAC_MODE_HALF_DUPLEX: u32 = 1 << 1;
pub const MAC_MODE_PORT_MII: u32 = 0x4;
pub const MAC_MODE_PORT_GMII: u32 = 0x8;
pub const MAC_MODE_PORT_MASK: u32 = 0xC;
pub const MAC_MODE_RX_STATISTICS: u32 = 0x0000_0800;
pub const MAC_MODE_TX_STATISTICS: u32 = 0x0000_4000;
pub const MAC_MODE_RESET: u32 = 1 << 0;
pub const MAC_MI_MODE_AUTO_POLL: u32 = 0x10;
pub const ENGINE_RESET: u32 = 1 << 0;
pub const ENGINE_ENABLE: u32 = 1 << 1;
pub const ENGINE_ATTENTION: u32 = 1 << 2;

pub const MI_COM_READ: u32 = 0x0800_0000;
pub const MI_COM_WRITE: u32 = 0x0400_0000;
pub const MI_COM_BUSY: u32 = 0x2000_0000;
pub const MI_COM_FAILED: u32 = 0x1000_0000;
pub const MI_COM_PHY_SHIFT: u32 = 21;
pub const MI_COM_REGISTER_SHIFT: u32 = 16;
pub const MI_COM_DATA_MASK: u32 = 0xFFFF;

pub const SEND_DATA_INITIATOR_MODE: usize = 0x0C00;
pub const SEND_DATA_COMPLETION_MODE: usize = 0x1000;
pub const SEND_BD_SELECTOR_MODE: usize = 0x1400;
pub const SEND_BD_INITIATOR_MODE: usize = 0x1800;
pub const SEND_BD_COMPLETION_MODE: usize = 0x1C00;
pub const RECEIVE_LIST_PLACEMENT_MODE: usize = 0x2000;
pub const RECEIVE_DATA_BD_INITIATOR_MODE: usize = 0x2400;
pub const RECEIVE_DATA_COMPLETION_MODE: usize = 0x2800;
pub const RECEIVE_BD_INITIATOR_MODE: usize = 0x2C00;
pub const RECEIVE_COMPLETION_MODE: usize = 0x3000;
pub const RECEIVE_LIST_SELECTOR_MODE: usize = 0x3400;
pub const MBUF_FREE_MODE: usize = 0x3800;
pub const HOST_COALESCING_MODE: usize = 0x3C00;
pub const HOST_COALESCING_RX_TICKS: usize = 0x3C08;
pub const HOST_COALESCING_TX_TICKS: usize = 0x3C0C;
pub const HOST_COALESCING_RX_FRAMES: usize = 0x3C10;
pub const HOST_COALESCING_TX_FRAMES: usize = 0x3C14;
pub const HOST_COALESCING_STATUS_ADDRESS: usize = 0x3C38;
pub const MEMORY_ARBITER_MODE: usize = 0x4000;
pub const BUFFER_MANAGER_MODE: usize = 0x4400;
pub const READ_DMA_MODE: usize = 0x4800;
pub const WRITE_DMA_MODE: usize = 0x4C00;
pub const DMA_COMPLETION_MODE: usize = 0x6400;
pub const GENERAL_MODE: usize = 0x6800;
pub const GENERAL_MISC_CONFIG: usize = 0x6804;
pub const GENERAL_LOCAL_CONTROL: usize = 0x6808;

pub const RECEIVE_STANDARD_RCB: usize = 0x2450;
pub const RCB_HOST_ADDRESS: usize = 0x0;
pub const RCB_MAXLEN_FLAGS: usize = 0x8;
pub const RCB_NIC_ADDRESS: usize = 0xC;
pub const RCB_BYTES: u32 = 0x10;
pub const RCB_DISABLED: u32 = 0x2;
pub const RCB_RING_SHIFT: u32 = 16;
pub const RCB_BUFFER_SHIFT: u32 = 2;

pub const GENERAL_CORE_CLOCK_RESET: u32 = 1 << 0;
pub const GENERAL_PCIE_RESET_BIT: u32 = 1 << 29;
pub const MEMORY_ARBITER_ENABLE: u32 = 1 << 1;
pub const GENERAL_MODE_HOST_SEND_RINGS: u32 = 0x0002_0000;
pub const GENERAL_MODE_NO_FRAME_CRACKING: u32 = 0x0000_0200;
pub const GENERAL_MODE_NO_PSEUDO_HEADER_CHECKSUM: u32 = 0x0010_0000 | 0x0080_0000;

pub const SRAM_FIRMWARE_MAILBOX: u32 = 0x0B50;
pub const FIRMWARE_MAGIC: u32 = 0x4B65_7654;
pub const SRAM_DATA_SIGNATURE: u32 = 0x0B54;
pub const SRAM_MAC_ADDRESS_HIGH: u32 = 0x0C14;
pub const SRAM_MAC_ADDRESS_LOW: u32 = 0x0C18;
pub const SRAM_MAC_MAILBOX_TAG: u32 = 0x484B;
pub const SRAM_SEND_RCB: u32 = 0x0100;
pub const SRAM_RETURN_RCB: u32 = 0x0200;
pub const SRAM_SEND_DESCRIPTORS: u32 = 0x4000;
pub const SRAM_RECEIVE_DESCRIPTORS: u32 = 0x6000;
pub const SEND_RCB_COUNT: u32 = 2;
pub const RETURN_RCB_COUNT: u32 = 4;

pub const STATUS_BLOCK_BYTES: usize = 80;
pub const STATUS_RETURN_PRODUCER: usize = 16;
pub const STATUS_SEND_CONSUMER: usize = 18;
