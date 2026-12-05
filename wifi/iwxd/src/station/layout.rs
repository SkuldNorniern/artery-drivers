#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    pub group: u8,
    pub opcode: u8,
}

impl Id {
    pub const fn new(group: u8, opcode: u8) -> Self {
        Self { group, opcode }
    }
}

pub const LEGACY: u8 = 0;
pub const LONG: u8 = 1;
pub const SYSTEM: u8 = 2;
pub const MAC_CONF: u8 = 3;
pub const DATA_PATH: u8 = 5;
pub const REGULATORY_AND_NVM: u8 = 0xc;

pub const INIT_EXTENDED_CFG: Id = Id::new(SYSTEM, 0x03);
pub const SOC_CONFIGURATION: Id = Id::new(SYSTEM, 0x01);
pub const NVM_ACCESS_COMPLETE: Id = Id::new(REGULATORY_AND_NVM, 0x00);
pub const NVM_GET_INFO: Id = Id::new(REGULATORY_AND_NVM, 0x02);
pub const DQA_ENABLE: Id = Id::new(DATA_PATH, 0x00);
pub const SCD_QUEUE_CONFIG: Id = Id::new(DATA_PATH, 0x17);
pub const SESSION_PROTECTION: Id = Id::new(MAC_CONF, 0x05);

pub const TX_ANT_CONFIG: Id = Id::new(LONG, 0x98);
pub const BT_CONFIG: Id = Id::new(LONG, 0x9b);
pub const MCC_UPDATE: Id = Id::new(LONG, 0xc8);
pub const PHY_CONTEXT: Id = Id::new(LONG, 0x08);
pub const MAC_CONTEXT: Id = Id::new(LONG, 0x28);
pub const BINDING_CONTEXT: Id = Id::new(LONG, 0x2b);
pub const ADD_STA: Id = Id::new(LONG, 0x18);
pub const ADD_STA_KEY: Id = Id::new(LONG, 0x17);
pub const REMOVE_STA: Id = Id::new(LONG, 0x19);
pub const MCAST_FILTER: Id = Id::new(LONG, 0xd0);
pub const SCAN_CONFIG: Id = Id::new(LONG, 0x0c);
pub const SCAN_REQUEST: Id = Id::new(LONG, 0x0d);
pub const SCAN_ABORT: Id = Id::new(LONG, 0x0e);

pub const INIT_COMPLETE_NOTIF: Id = Id::new(LEGACY, 0x04);
pub const SCAN_COMPLETE_NOTIF: Id = Id::new(LEGACY, 0x0f);
pub const TX_COMMAND: Id = Id::new(LEGACY, 0x1c);
pub const RX_MPDU_NOTIF: Id = Id::new(LEGACY, 0xc1);
pub const MISSED_BEACONS_NOTIF: Id = Id::new(MAC_CONF, 0xf6);
pub const SESSION_PROTECTION_NOTIF: Id = Id::new(MAC_CONF, 0xfb);

pub const CAPA_ULTRA_HIGH_BAND: u32 = 48;

pub const PHY_CONTEXT_VERSIONS: [u8; 2] = [3, 4];
pub const SCD_QUEUE_VERSION: u8 = 3;
pub const TX_NOTIF_RATE_V2_AFTER: u8 = 6;

pub const CONTEXT_ADD: u32 = 1;
pub const CONTEXT_MODIFY: u32 = 2;
pub const CONTEXT_REMOVE: u32 = 3;
pub const CONTEXT_INVALID: u32 = 0xffff_ffff;
pub const CONTEXT_COLOR_SHIFT: u32 = 8;

pub const STATUS_SUCCESS: u32 = 1;
pub const RESPONSE_FAILED: u8 = 0x40;

pub const WORLD_DOMAIN: [u8; 2] = *b"ZZ";
pub const MCC_SOURCE_GET_CURRENT: u8 = 0x10;

pub const MAC_ID: u32 = 0;
pub const PHY_ID: u32 = 0;
pub const STATION_ID: u8 = 0;
pub const TX_QUEUE_ID: u16 = 1;
pub const MGMT_TID: u8 = 15;
pub const LMAC_24G: u32 = 0;
pub const LMAC_5G: u32 = 1;

pub const BAND_5G: u8 = 0;
pub const BAND_24G: u8 = 1;
pub const WIDTH_20: u8 = 0;
pub const CONTROL_BELOW: u8 = 0;

pub mod init_extended_cfg {
    pub const BYTES: usize = 4;
    pub const NVM: u32 = 1 << 1;
}

pub mod nvm_info {
    pub const BYTES: usize = 468;
    pub const MAC_SKU_FLAGS: usize = 8;
    pub const TX_CHAINS: usize = 12;
    pub const RX_CHAINS: usize = 16;
    pub const LAR_ENABLED: usize = 20;
    pub const SKU_BAND_24G: u32 = 1 << 0;
    pub const SKU_BAND_5G: u32 = 1 << 1;
}

pub mod soc_configuration {
    pub const BYTES: usize = 8;
    pub const DISCRETE: u32 = 1 << 0;
}

pub mod bt_config {
    pub const BYTES: usize = 8;
    pub const MODE_WIFI: u32 = 3;
}

pub mod mcc_update {
    pub const BYTES: usize = 28;
    pub const SOURCE: usize = 2;
    pub const RESPONSE_HEAD_BYTES: usize = 20;
    pub const RESPONSE_STATUS: usize = 0;
    pub const RESPONSE_COUNTRY: usize = 4;
    pub const RESPONSE_CHANNELS: usize = 16;
}

pub mod scan_config {
    pub const BYTES: usize = 12;
    pub const BROADCAST_STATION: usize = 2;
    pub const TX_CHAINS: usize = 4;
    pub const RX_CHAINS: usize = 8;
    pub const NO_BROADCAST_STATION: u8 = 0xff;
}

pub mod phy_context {
    pub const BYTES: usize = 28;
    pub const BYTES_ULTRA_HIGH_BAND: usize = 32;
    pub const ACTION: usize = 4;
    pub const BAND: usize = 8;
    pub const CHANNEL: usize = 9;
    pub const WIDTH: usize = 10;
    pub const CONTROL: usize = 11;
    pub const LMAC: usize = 12;
    pub const RX_CHAIN: usize = 16;
    pub const ULTRA_HIGH_BAND_CHANNEL: usize = 8;
    pub const ULTRA_HIGH_BAND_BAND: usize = 12;
    pub const ULTRA_HIGH_BAND_WIDTH: usize = 13;
    pub const ULTRA_HIGH_BAND_CONTROL: usize = 14;
    pub const ULTRA_HIGH_BAND_LMAC: usize = 16;
    pub const ULTRA_HIGH_BAND_RX_CHAIN: usize = 20;
    pub const RX_CHAIN_VALID_SHIFT: u32 = 1;
    pub const RX_CHAIN_IDLE_COUNT_SHIFT: u32 = 10;
    pub const RX_CHAIN_ACTIVE_COUNT_SHIFT: u32 = 12;
}

pub mod mac_context {
    pub const BYTES: usize = 148;
    pub const ACTION: usize = 4;
    pub const TYPE: usize = 8;
    pub const TSF: usize = 12;
    pub const NODE_ADDRESS: usize = 16;
    pub const BSSID: usize = 24;
    pub const CCK_RATES: usize = 32;
    pub const OFDM_RATES: usize = 36;
    pub const FILTER: usize = 52;
    pub const QOS: usize = 56;
    pub const ACCESS_CATEGORIES: usize = 60;
    pub const ACCESS_CATEGORY_BYTES: usize = 8;
    pub const ACCESS_CATEGORY_COUNT: usize = 5;
    pub const STATION: usize = 100;
    pub const STATION_ASSOCIATED: usize = 100;
    pub const STATION_BEACON_INTERVAL: usize = 116;
    pub const STATION_DTIM_INTERVAL: usize = 124;
    pub const STATION_LISTEN_INTERVAL: usize = 132;
    pub const STATION_AID: usize = 136;
    pub const TYPE_BSS_STATION: u32 = 5;
    pub const TSF_A: u32 = 0;
    pub const FILTER_ACCEPT_GROUP: u32 = 1 << 2;
    pub const FILTER_BEACON: u32 = 1 << 6;
    pub const QOS_UPDATE_EDCA: u32 = 1 << 0;
    pub const AID_MASK: u32 = 0x3fff;
    pub const OFDM_ALL: u32 = 0x0fff;
    pub const CCK_ALL: u32 = 0x000f;
    pub const CW_MIN: u16 = 15;
    pub const CW_MAX: u16 = 1023;
    pub const AIFSN: u8 = 2;
    pub const BEACON_INTERVAL_TU: u32 = 100;
    pub const LISTEN_INTERVAL: u32 = 10;
}

pub mod binding {
    pub const BYTES: usize = 28;
    pub const ACTION: usize = 4;
    pub const MACS: usize = 8;
    pub const MACS_COUNT: usize = 3;
    pub const PHY: usize = 20;
    pub const LMAC: usize = 24;
}

pub mod add_sta {
    pub const BYTES: usize = 48;
    pub const ADD_MODIFY: usize = 0;
    pub const MAC_CONTEXT: usize = 4;
    pub const ADDRESS: usize = 8;
    pub const STATION_ID: usize = 16;
    pub const FLAGS: usize = 20;
    pub const FLAGS_MASK: usize = 24;
    pub const TYPE: usize = 35;
    pub const AID: usize = 36;
    pub const QUEUE_MASK: usize = 40;
    pub const TYPE_LINK: u8 = 0;
    pub const FLAGS_MASK_WIDTH_AND_STREAMS: u32 = 0x3c00_0000;
    pub const STATUS_MASK: u32 = 0xff;
}

pub mod add_sta_key {
    pub const BYTES: usize = 76;
    pub const STATION_ID: usize = 0;
    pub const OFFSET: usize = 1;
    pub const FLAGS: usize = 2;
    pub const KEY: usize = 4;
    pub const KEY_BYTES: usize = 32;
    pub const TRANSMIT_COUNTER: usize = 68;
    pub const CIPHER_CCMP: u16 = 2;
    pub const WEP_KEY_MAP: u16 = 1 << 3;
    pub const KEY_ID_SHIFT: u16 = 8;
    pub const MULTICAST: u16 = 1 << 14;
    pub const PAIRWISE_OFFSET: u8 = 0;
    pub const GROUP_OFFSET: u8 = 1;
}

pub mod remove_sta {
    pub const BYTES: usize = 4;
}

pub mod mcast_filter {
    pub const BYTES: usize = 12;
    pub const FILTER_OWN: usize = 0;
    pub const PASS_ALL: usize = 3;
    pub const BSSID: usize = 4;
}

pub mod session_protection {
    pub const BYTES: usize = 24;
    pub const ACTION: usize = 4;
    pub const CONFIG: usize = 8;
    pub const DURATION: usize = 12;
    pub const CONFIG_ASSOCIATION: u32 = 0;
    pub const DURATION_TU: u32 = 900;
}

pub mod scd_queue {
    pub const BYTES: usize = 36;
    pub const OPERATION: usize = 0;
    pub const STATION_MASK: usize = 4;
    pub const TID: usize = 8;
    pub const FLAGS: usize = 12;
    pub const SIZE_CODE: usize = 16;
    pub const BYTE_COUNT_TABLE: usize = 20;
    pub const DESCRIPTORS: usize = 28;
    pub const ADD: u32 = 0;
    pub const RESPONSE_BYTES: usize = 8;
    pub const RESPONSE_QUEUE: usize = 0;
    pub const RESPONSE_WRITE_POINTER: usize = 4;
}

pub mod scan_request {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ChannelBand {
        Flag,
        Byte(usize),
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Layout {
        pub version: u8,
        pub bytes: usize,
        pub channels_max: usize,
        pub channel_bytes: usize,
        pub channel_band: ChannelBand,
        pub channel_psd: Option<usize>,
    }

    pub const BYTES: usize = 1940;
    pub const CHANNELS_MAX: usize = 67;
    pub const CHANNEL_BAND_BYTE: usize = 5;

    pub static LAYOUTS: [Layout; 2] = [V15, V17];

    pub const V15: Layout = Layout {
        version: 15,
        bytes: BYTES,
        channels_max: CHANNELS_MAX,
        channel_bytes: CHANNEL_BYTES,
        channel_band: ChannelBand::Byte(CHANNEL_BAND_BYTE),
        channel_psd: None,
    };

    pub const V17: Layout = Layout {
        version: 17,
        bytes: BYTES,
        channels_max: CHANNELS_MAX,
        channel_bytes: CHANNEL_BYTES,
        channel_band: ChannelBand::Flag,
        channel_psd: Some(CHANNEL_PSD),
    };

    pub const PRIORITY: usize = 4;
    pub const GENERAL: usize = 8;
    pub const GENERAL_FLAGS: usize = 8;
    pub const GENERAL_ACTIVE_DWELL: usize = 12;
    pub const GENERAL_ADAPTIVE_2G: usize = 14;
    pub const GENERAL_ADAPTIVE_5G: usize = 15;
    pub const GENERAL_ADAPTIVE_SOCIAL: usize = 16;
    pub const GENERAL_ADAPTIVE_BUDGET: usize = 18;
    pub const GENERAL_MAX_OUT_OF_TIME: usize = 20;
    pub const GENERAL_SUSPEND: usize = 28;
    pub const GENERAL_PRIORITY: usize = 36;
    pub const GENERAL_PASSIVE_DWELL: usize = 40;
    pub const CHANNELS: usize = 44;
    pub const CHANNELS_COUNT: usize = 45;
    pub const CHANNELS_FIRST: usize = 48;
    pub const CHANNEL_BYTES: usize = 8;
    pub const CHANNEL_FLAGS: usize = 0;
    pub const CHANNEL_NUMBER: usize = 4;
    pub const CHANNEL_ITERATIONS: usize = 6;
    pub const CHANNEL_BAND_SHIFT: u32 = 30;
    pub const CHANNEL_ORDER: u8 = 1 << 5;
    pub const SCHEDULE: usize = 584;
    pub const SCHEDULE_ITERATIONS: usize = 586;
    pub const PROBE: usize = 596;
    pub const PROBE_MAC_HEADER: usize = 596;
    pub const PROBE_BAND_DATA: usize = 600;
    pub const PROBE_COMMON: usize = 612;
    pub const PROBE_BUFFER: usize = 616;
    pub const PROBE_BUFFER_BYTES: usize = 512;
    pub const CHANNEL_PSD: usize = 5;
    pub const PSD_UNKNOWN: u8 = 0x80;
    pub const OVERRIDE_GO_FRIENDLY: u8 = 10;
    pub const OVERRIDE_SOCIAL: u8 = 2;
    pub const OVERRIDES: usize = 46;
    pub const GENERAL_PASS_ALL: u16 = 1 << 1;
    pub const GENERAL_NOTIFY_ITERATION: u16 = 1 << 2;
    pub const GENERAL_ADAPTIVE_DWELL: u16 = 1 << 7;
    pub const GENERAL_FORCE_PASSIVE: u16 = 1 << 11;
    pub const PRIORITY_EXT_6: u32 = 6;
    pub const DWELL_ACTIVE: u8 = 10;
    pub const DWELL_PASSIVE: u8 = 110;
    pub const ADAPTIVE_2G: u8 = 2;
    pub const ADAPTIVE_5G: u8 = 8;
    pub const ADAPTIVE_SOCIAL: u8 = 10;
    pub const ADAPTIVE_BUDGET_TU: u16 = 300;
}

pub mod scan_complete {
    pub const BYTES: usize = 16;
    pub const STATUS: usize = 6;
    pub const STATUS_SUCCESS: u8 = 1;
}

pub mod tx_command {
    pub const HEADER_BYTES: usize = 4;
    pub const BYTES: usize = 28;
    pub const LENGTH: usize = 0;
    pub const FLAGS: usize = 2;
    pub const OFFLOAD: usize = 4;
    pub const RATE: usize = 16;
    pub const FIRST_BLOCK_BYTES: usize = 20;
    pub const FLAG_FIXED_RATE: u16 = 1 << 0;
    pub const FLAG_NO_ENCRYPT: u16 = 1 << 1;
    pub const OFFLOAD_HEADER_SHIFT: u32 = 8;
    pub const OFFLOAD_PAD: u32 = 1 << 13;
    pub const RATE_ANTENNA_A: u32 = 1 << 14;
    pub const RATE_OFDM_V2: u32 = 1 << 8;
    pub const OFDM_6_MBPS_V2: u32 = 0;
    pub const OFDM_6_MBPS_V1: u32 = 0x0d;
}

pub mod tx_descriptor {
    pub const BYTES: usize = 256;
    pub const BLOCKS_AT: usize = 0;
    pub const BLOCK_AT: usize = 2;
    pub const BLOCK_BYTES: usize = 10;
    pub const BLOCKS_MAX: usize = 25;
    pub const BYTE_COUNT_BYTES: usize = 2048;
    pub const BYTE_COUNT_CHUNK_SHIFT: u32 = 14;
    pub const FETCH_CHUNK_BYTES: usize = 64;
}

pub mod rx_mpdu {
    pub const DESCRIPTOR_BYTES: usize = 64;
    pub const LENGTH: usize = 0;
    pub const FLAGS2: usize = 3;
    pub const STATUS: usize = 12;
    pub const RATE: usize = 36;
    pub const ENERGY_A: usize = 40;
    pub const ENERGY_B: usize = 41;
    pub const CHANNEL: usize = 42;
    pub const FLAGS2_HEADER_LENGTH_MASK: u8 = 0x1f;
    pub const FLAGS2_PAD: u8 = 0x20;
    pub const STATUS_CRC_OK: u32 = 1 << 0;
    pub const STATUS_OVERRUN_OK: u32 = 1 << 1;
    pub const STATUS_MIC_OK: u32 = 1 << 6;
    pub const STATUS_ENCRYPTION_MASK: u32 = 7 << 8;
    pub const STATUS_ENCRYPTION_CCMP: u32 = 2 << 8;
    pub const STATUS_DECRYPTED: u32 = 1 << 11;
    pub const CCMP_HEADER_BYTES: usize = 8;
    pub const CCMP_MIC_BYTES: usize = 8;
    pub const FIRMWARE_STRIPS_MIC: bool = false;
}

pub mod missed_beacons {
    pub const BYTES: usize = 20;
    pub const CONSECUTIVE: usize = 8;
    pub const THRESHOLD: u32 = 8;
}

pub mod csr {
    pub const MAC_ADDRESS_BASE: u32 = 0x380;
    pub const OTP_LOW: u32 = 0x00;
    pub const OTP_HIGH: u32 = 0x04;
    pub const STRAP_LOW: u32 = 0x08;
    pub const STRAP_HIGH: u32 = 0x0c;
}
