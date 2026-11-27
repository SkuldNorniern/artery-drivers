use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub mod queues;

pub const STATION_ID_LOW: u32 = 0x8000;
pub const STATION_ID_HIGH: u32 = 0x8004;
const ADDRESS_HIGH_MASK: u32 = 0x0000_FFFF;
const BSS_MASK_LOW: u32 = 0x80E0;
const BSS_MASK_HIGH: u32 = 0x80E4;
const BSS_ID_LOW: u32 = 0x8008;
const BSS_ID_HIGH: u32 = 0x800C;
const AID_SHIFT: u32 = 16;
const AID_MASK: u32 = 0x3FFF;
const STA_RTS_DEFAULT: u32 = 0x0080_0000;
const STA_CRYPT_MIC: u32 = 0x0800_0000;
const STA_MCAST_SEARCH: u32 = 0x8000_0000;
const STA_KEY_SEARCH: u32 = 0x1000_0000;
const STA_AP: u32 = 0x0001_0000;
const STA_ADHOC: u32 = 0x0002_0000;
const STA_PRESERVE_SEQUENCE: u32 = 0x2000_0000;
pub const STA_BASE_RATE_11B: u32 = 0x0200_0000;
const CONFIG: u32 = 0x0014;
const CONFIG_ADHOC_INDICATION: u32 = 0x20;
const INTERRUPT_STATUS: u32 = 0x0080;
const RSSI_THRESHOLD: u32 = 0x8018;
const RSSI_THRESHOLD_DEFAULT: u32 = 0x700;
pub const DEFAULT_ANTENNA: u32 = 0x8058;
const AES_MUTE_MASK_1: u32 = 0x8060;
const AES_MUTE_MGMT: u32 = 0xFFFF_0000;
const AES_MUTE_MGMT_VALUE: u32 = 0xC7FF;
const MIC_QOS_CONTROL: u32 = 0x8118;
const MIC_QOS_SELECT: u32 = 0x811C;
const QOS_NO_ACK: u32 = 0x8108;
const TXOP_X: u32 = 0x81EC;
const TXOP_X_VALUE: u32 = 0xFF;
const TXOP_RANGES: [u32; 4] = [0x81F0, 0x81F4, 0x81F8, 0x81FC];
const SIFS: u32 = 0x1030;
const SLOT: u32 = 0x1070;
const EIFS: u32 = 0x10B0;
const USEC: u32 = 0x801C;
const USEC_VALUE: u32 = 0x7F;
const USEC_TX_LATENCY: u32 = 0x007F_C000;
const USEC_RX_LATENCY: u32 = 0x1F80_0000;
const TIME_OUT: u32 = 0x8014;
const TIME_OUT_ACK: u32 = 0x3FFF;
const TIME_OUT_CTS: u32 = 0x3FFF_0000;
const AHB_MODE: u32 = 0x4024;
const AHB_PREFETCH: u32 = 0x4;
const TX_CONFIG: u32 = 0x0030;
const RX_CONFIG: u32 = 0x0034;
const DMA_SIZE_MASK: u32 = 0x7;
const DMA_128_BYTES: u32 = 5;
const TX_TRIGGER: u32 = 0x3F0;
const TX_TRIGGER_256: u32 = 0x40 >> 4;
const RX_FIFO_CONFIG: u32 = 0x8114;
const OBSERVE: u32 = 0x4080;
const RX_INTERRUPT_MITIGATION: u32 = 0x002C;
const MITIGATION_LAST: u32 = 0x0000_FFFF;
const MITIGATION_FIRST: u32 = 0xFFFF_0000;
const INTERRUPT_MASK: u32 = 0x00A0;
const INTERRUPT_MASK_S2: u32 = 0x00AC;
const INTERRUPT_MASK_S2_GENERIC_TIMER: u32 = 0x0080_0000;
const SYNC_CAUSE: u32 = 0x4028;
const SYNC_ENABLE: u32 = 0x402C;
const SYNC_MASK: u32 = 0x4034;
const SYNC_DEFAULT: u32 = 0x0000_0013 | 0x0000_2000 | 0x0000_1000;
const GLOBAL_TX_TIMEOUT: u32 = 0x0064;
const CARRIER_SENSE: u32 = 0x006C;
const TIMEOUT_LIMIT_SHIFT: u32 = 16;
const MAC_MODE_2040: u32 = 0x8318;
const CLOCK_RATE: u32 = 44;
const SLOT_TIME_US: u32 = 9;
const SIFS_TIME_US: u32 = 10;
const ACK_TIMEOUT_US: u32 = 64;
const CTS_TIMEOUT_US: u32 = 48;
const TX_GLOBAL_TIMEOUT_TU: u32 = 25;
const CARRIER_TIMEOUT: u32 = 0xF;
const RX_MITIGATION_LAST: u32 = 250;
const RX_MITIGATION_FIRST: u32 = 700;
const INTERRUPT_BITS: u32 = 0x0000_0100 | 0x0000_0800 | 0x0000_0004 | 0x0000_0020 | 0x0080_0000;
const INTERRUPT_MITIGATION_RX: u32 = 0x8000_0000 | 0x0100_0000;
const INTERRUPT_TX_OK: u32 = 0x0000_0040;
const PHY_TURBO: u32 = 0x9804;
const PHY_TURBO_DAC_FIFO: u32 = 0x800;
const PHY_TURBO_BASE: u32 = 0x40 | 0x80 | 0x200 | 0x100;
const PHY_MODE: u32 = 0xA200;
const PHY_MODE_DYNAMIC: u32 = 0x04;
const PHY_RX_CHAIN: u32 = 0x99A4;
const PHY_CAL_CHAIN: u32 = 0xA39C;
const SELF_GENERATE_MASK: u32 = 0x832C;
const PCU_MISC_MODE_2: u32 = 0x8344;
const PCU_CFP_IGNORE: u32 = 0x80;
const PCU_MULTICAST_KEY_ID: u32 = 0x40;
const DIAG: u32 = 0x8048;
pub const DIAG_RX_DISABLE: u32 = 0x20;
pub const DIAG_RX_ABORT: u32 = 0x0200_0000;
const COMMAND: u32 = 0x0008;
const COMMAND_RX_ENABLE: u32 = 0x4;
const RX_FILTER: u32 = 0x803C;
const FILTER_UNICAST: u32 = 0x1;
const FILTER_MULTICAST: u32 = 0x2;
const FILTER_BROADCAST: u32 = 0x4;
const FILTER_BEACON: u32 = 0x10;
const MULTICAST_FILTER_LOW: u32 = 0x8040;
const MULTICAST_FILTER_HIGH: u32 = 0x8044;
const LED_CONFIG: u32 = 0x1F04;
const LED_KEEP: u32 = 0x0000_0C00 | 0x0000_0380 | 0x0000_0070 | 0x0000_0008;
const LED_SLOW_CLOCK: u32 = 0x3;

pub const CHAIN_MASK: u32 = 1;

pub fn management_mute<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.field(AES_MUTE_MASK_1, AES_MUTE_MGMT, AES_MUTE_MGMT_VALUE)
}

pub fn override_ini<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.set(DIAG, DIAG_RX_DISABLE | DIAG_RX_ABORT)?;
    wmi.read_modify_write(PCU_MISC_MODE_2, PCU_CFP_IGNORE, PCU_MULTICAST_KEY_ID)
}

pub fn channel_registers<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    let fifo = wmi.read(PHY_TURBO)? & PHY_TURBO_DAC_FIFO;
    wmi.write([
        Write {
            address: PHY_TURBO,
            value: PHY_TURBO_BASE | fifo,
        },
        Write {
            address: MAC_MODE_2040,
            value: 0,
        },
        Write {
            address: GLOBAL_TX_TIMEOUT,
            value: TX_GLOBAL_TIMEOUT_TU << TIMEOUT_LIMIT_SHIFT,
        },
        Write {
            address: CARRIER_SENSE,
            value: CARRIER_TIMEOUT << TIMEOUT_LIMIT_SHIFT,
        },
    ])
}

pub fn chain_masks<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.write([
        Write {
            address: PHY_RX_CHAIN,
            value: CHAIN_MASK,
        },
        Write {
            address: PHY_CAL_CHAIN,
            value: CHAIN_MASK,
        },
        Write {
            address: SELF_GENERATE_MASK,
            value: CHAIN_MASK,
        },
    ])
}

pub fn rf_mode<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(PHY_MODE, PHY_MODE_DYNAMIC)
}

pub fn station_address<T: Transport>(
    wmi: &mut Wmi<T>,
    address: [u8; 6],
    bssid: [u8; 6],
    aid: u16,
) -> Result<(), Error> {
    wmi.write([
        Write {
            address: STATION_ID_LOW,
            value: u32::from_le_bytes([address[0], address[1], address[2], address[3]]),
        },
        Write {
            address: BSS_MASK_LOW,
            value: u32::MAX,
        },
        Write {
            address: BSS_MASK_HIGH,
            value: 0xFFFF,
        },
        Write {
            address: BSS_ID_LOW,
            value: u32::from_le_bytes([bssid[0], bssid[1], bssid[2], bssid[3]]),
        },
        Write {
            address: BSS_ID_HIGH,
            value: u32::from(u16::from_le_bytes([bssid[4], bssid[5]]))
                | (u32::from(aid) & AID_MASK) << AID_SHIFT,
        },
    ])?;
    wmi.read_modify_write(
        STATION_ID_HIGH,
        u32::from(u16::from_le_bytes([address[4], address[5]])),
        ADDRESS_HIGH_MASK,
    )
}

pub fn operating_mode<T: Transport>(
    wmi: &mut Wmi<T>,
    base_rate: u32,
    antenna: u32,
) -> Result<(), Error> {
    wmi.read_modify_write(
        STATION_ID_HIGH,
        base_rate | STA_RTS_DEFAULT | STA_CRYPT_MIC | STA_MCAST_SEARCH,
        !ADDRESS_HIGH_MASK,
    )?;
    wmi.put(DEFAULT_ANTENNA, antenna)?;
    wmi.put(INTERRUPT_STATUS, u32::MAX)?;
    wmi.put(RSSI_THRESHOLD, RSSI_THRESHOLD_DEFAULT)?;
    wmi.clear(CONFIG, CONFIG_ADHOC_INDICATION)?;
    wmi.read_modify_write(STATION_ID_HIGH, STA_KEY_SEARCH, STA_AP | STA_ADHOC)
}

pub fn qos<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.write([
        Write {
            address: MIC_QOS_CONTROL,
            value: 0x100AA,
        },
        Write {
            address: MIC_QOS_SELECT,
            value: 0x3210,
        },
        Write {
            address: QOS_NO_ACK,
            value: 2 | 5 << 2,
        },
        Write {
            address: TXOP_X,
            value: TXOP_X_VALUE,
        },
        Write {
            address: TXOP_RANGES[0],
            value: u32::MAX,
        },
        Write {
            address: TXOP_RANGES[1],
            value: u32::MAX,
        },
        Write {
            address: TXOP_RANGES[2],
            value: u32::MAX,
        },
        Write {
            address: TXOP_RANGES[3],
            value: u32::MAX,
        },
    ])
}

pub fn interrupt_masks<T: Transport>(wmi: &mut Wmi<T>, transmit_s2: u32) -> Result<(), Error> {
    wmi.write([
        Write {
            address: INTERRUPT_MASK,
            value: INTERRUPT_BITS | INTERRUPT_MITIGATION_RX | INTERRUPT_TX_OK,
        },
        Write {
            address: INTERRUPT_MASK_S2,
            value: transmit_s2 | INTERRUPT_MASK_S2_GENERIC_TIMER,
        },
        Write {
            address: SYNC_CAUSE,
            value: u32::MAX,
        },
        Write {
            address: SYNC_ENABLE,
            value: SYNC_DEFAULT,
        },
        Write {
            address: SYNC_MASK,
            value: 0,
        },
    ])
}

pub fn global_settings<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    let eifs = wmi.read(EIFS)? / CLOCK_RATE;
    let usec = wmi.read(USEC)?;
    let slot = SLOT_TIME_US;
    let ack = slot + SIFS_TIME_US + ACK_TIMEOUT_US - SIFS_TIME_US - slot;
    let cts = slot + SIFS_TIME_US + CTS_TIMEOUT_US - SIFS_TIME_US - slot;
    wmi.put(SIFS, ((SIFS_TIME_US - 2) * CLOCK_RATE).min(0xFFFF))?;
    wmi.put(SLOT, (slot * CLOCK_RATE).min(0xFFFF))?;
    wmi.field(TIME_OUT, TIME_OUT_ACK, ack * CLOCK_RATE)?;
    wmi.field(TIME_OUT, TIME_OUT_CTS, cts * CLOCK_RATE)?;
    wmi.put(EIFS, eifs * CLOCK_RATE)?;
    wmi.read_modify_write(
        USEC,
        (CLOCK_RATE - 1) | (usec & (USEC_TX_LATENCY | USEC_RX_LATENCY)),
        USEC_TX_LATENCY | USEC_RX_LATENCY | USEC_VALUE,
    )
}

pub fn preserve_sequence<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.set(STATION_ID_HIGH, STA_PRESERVE_SEQUENCE)
}

pub fn dma<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.set(AHB_MODE, AHB_PREFETCH)?;
    wmi.read_modify_write(TX_CONFIG, DMA_128_BYTES, DMA_SIZE_MASK)?;
    wmi.field(TX_CONFIG, TX_TRIGGER, TX_TRIGGER_256)?;
    wmi.read_modify_write(RX_CONFIG, DMA_128_BYTES, DMA_SIZE_MASK)?;
    wmi.put(RX_FIFO_CONFIG, 0x200)?;
    wmi.put(OBSERVE, 8)?;
    wmi.field(RX_INTERRUPT_MITIGATION, MITIGATION_LAST, RX_MITIGATION_LAST)?;
    wmi.field(
        RX_INTERRUPT_MITIGATION,
        MITIGATION_FIRST,
        RX_MITIGATION_FIRST,
    )
}

pub fn led_config<T: Transport>(wmi: &mut Wmi<T>, saved: u32) -> Result<(), Error> {
    wmi.put(LED_CONFIG, (saved & LED_KEEP) | LED_SLOW_CLOCK)
}

pub fn led_state<T: Transport>(wmi: &mut Wmi<T>) -> Result<u32, Error> {
    wmi.read(LED_CONFIG)
}

pub fn enable_receive<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(COMMAND, COMMAND_RX_ENABLE)
}

pub fn start_pcu_receive<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.clear(DIAG, DIAG_RX_DISABLE | DIAG_RX_ABORT)
}

pub fn receive_filter<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    wmi.put(
        RX_FILTER,
        FILTER_UNICAST | FILTER_MULTICAST | FILTER_BROADCAST | FILTER_BEACON,
    )?;
    wmi.write([
        Write {
            address: MULTICAST_FILTER_LOW,
            value: u32::MAX,
        },
        Write {
            address: MULTICAST_FILTER_HIGH,
            value: u32::MAX,
        },
    ])
}
