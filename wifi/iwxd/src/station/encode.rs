use super::layout::{
    CONTEXT_COLOR_SHIFT, CONTEXT_INVALID, CONTROL_BELOW, LMAC_24G, MAC_ID, PHY_ID, STATION_ID,
    WIDTH_20, add_sta, add_sta_key, binding, bt_config, init_extended_cfg, mac_context,
    mcast_filter, mcc_update, phy_context, scan_config, scan_request, scd_queue,
    session_protection, soc_configuration, tx_command,
};
use wifiport::message::{InstallKey, KeyKind};

pub type Address = [u8; 6];

struct Put<'a>(&'a mut [u8]);

impl Put<'_> {
    fn u8(&mut self, at: usize, value: u8) {
        self.0[at] = value;
    }

    fn u16(&mut self, at: usize, value: u16) {
        self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, at: usize, value: u64) {
        self.0[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn raw(&mut self, at: usize, value: &[u8]) {
        self.0[at..at + value.len()].copy_from_slice(value);
    }
}

pub const fn context_id(id: u32) -> u32 {
    id | (id << CONTEXT_COLOR_SHIFT)
}

pub fn init_extended_cfg() -> [u8; init_extended_cfg::BYTES] {
    init_extended_cfg::NVM.to_le_bytes()
}

pub const fn zero_word() -> [u8; 4] {
    [0; 4]
}

pub fn tx_antennas(mask: u32) -> [u8; 4] {
    mask.to_le_bytes()
}

pub fn bt_config() -> [u8; bt_config::BYTES] {
    let mut out = [0u8; bt_config::BYTES];
    Put(&mut out).u32(0, bt_config::MODE_WIFI);
    out
}

pub fn soc_configuration() -> [u8; soc_configuration::BYTES] {
    let mut out = [0u8; soc_configuration::BYTES];
    Put(&mut out).u32(0, soc_configuration::DISCRETE);
    out
}

pub fn dqa_enable(queue: u16) -> [u8; 4] {
    u32::from(queue).to_le_bytes()
}

pub fn mcc_update(country: [u8; 2], source: u8) -> [u8; mcc_update::BYTES] {
    let mut out = [0u8; mcc_update::BYTES];
    let mut put = Put(&mut out);
    put.u16(0, u16::from_be_bytes(country));
    put.u8(mcc_update::SOURCE, source);
    out
}

pub fn scan_config(tx_chains: u32, rx_chains: u32) -> [u8; scan_config::BYTES] {
    let mut out = [0u8; scan_config::BYTES];
    let mut put = Put(&mut out);
    put.u8(
        scan_config::BROADCAST_STATION,
        scan_config::NO_BROADCAST_STATION,
    );
    put.u32(scan_config::TX_CHAINS, tx_chains);
    put.u32(scan_config::RX_CHAINS, rx_chains);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channel {
    pub number: u8,
    pub band_24g: bool,
}

pub struct Encoded<const N: usize> {
    pub bytes: [u8; N],
    pub length: usize,
}

impl<const N: usize> Encoded<N> {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

pub fn phy_context(
    action: u32,
    channel: Channel,
    rx_chains: u32,
    ultra_high_band: bool,
) -> Encoded<{ phy_context::BYTES_ULTRA_HIGH_BAND }> {
    let mut bytes = [0u8; phy_context::BYTES_ULTRA_HIGH_BAND];
    let mut put = Put(&mut bytes);
    put.u32(0, context_id(PHY_ID));
    put.u32(phy_context::ACTION, action);
    let lmac = if channel.band_24g { LMAC_24G } else { 1 };
    let band = u8::from(channel.band_24g);
    let chains = (rx_chains << phy_context::RX_CHAIN_VALID_SHIFT)
        | (1 << phy_context::RX_CHAIN_IDLE_COUNT_SHIFT)
        | (1 << phy_context::RX_CHAIN_ACTIVE_COUNT_SHIFT);
    let length = if ultra_high_band {
        put.u32(
            phy_context::ULTRA_HIGH_BAND_CHANNEL,
            u32::from(channel.number),
        );
        put.u8(phy_context::ULTRA_HIGH_BAND_BAND, band);
        put.u8(phy_context::ULTRA_HIGH_BAND_WIDTH, WIDTH_20);
        put.u8(phy_context::ULTRA_HIGH_BAND_CONTROL, CONTROL_BELOW);
        put.u32(phy_context::ULTRA_HIGH_BAND_LMAC, lmac);
        put.u32(phy_context::ULTRA_HIGH_BAND_RX_CHAIN, chains);
        phy_context::BYTES_ULTRA_HIGH_BAND
    } else {
        put.u8(phy_context::BAND, band);
        put.u8(phy_context::CHANNEL, channel.number);
        put.u8(phy_context::WIDTH, WIDTH_20);
        put.u8(phy_context::CONTROL, CONTROL_BELOW);
        put.u32(phy_context::LMAC, lmac);
        put.u32(phy_context::RX_CHAIN, chains);
        phy_context::BYTES
    };
    Encoded { bytes, length }
}

pub struct MacContext {
    pub action: u32,
    pub address: Address,
    pub bssid: Address,
    pub aid: Option<u16>,
}

pub fn mac_context(context: &MacContext) -> [u8; mac_context::BYTES] {
    let mut out = [0u8; mac_context::BYTES];
    let mut put = Put(&mut out);
    put.u32(0, context_id(MAC_ID));
    put.u32(mac_context::ACTION, context.action);
    put.u32(mac_context::TYPE, mac_context::TYPE_BSS_STATION);
    put.u32(mac_context::TSF, mac_context::TSF_A);
    put.raw(mac_context::NODE_ADDRESS, &context.address);
    put.raw(mac_context::BSSID, &context.bssid);
    put.u32(mac_context::CCK_RATES, mac_context::CCK_ALL);
    put.u32(mac_context::OFDM_RATES, mac_context::OFDM_ALL);
    let mut filter = mac_context::FILTER_ACCEPT_GROUP;
    if context.aid.is_none() {
        filter |= mac_context::FILTER_BEACON;
    }
    put.u32(mac_context::FILTER, filter);
    put.u32(mac_context::QOS, mac_context::QOS_UPDATE_EDCA);
    for category in 0..mac_context::ACCESS_CATEGORY_COUNT - 1 {
        let at = mac_context::ACCESS_CATEGORIES + category * mac_context::ACCESS_CATEGORY_BYTES;
        put.u16(at, mac_context::CW_MIN);
        put.u16(at + 2, mac_context::CW_MAX);
        put.u8(at + 4, mac_context::AIFSN);
        put.u8(at + 5, 1 << category);
    }
    put.u32(
        mac_context::STATION_ASSOCIATED,
        u32::from(context.aid.is_some()),
    );
    put.u32(
        mac_context::STATION_BEACON_INTERVAL,
        mac_context::BEACON_INTERVAL_TU,
    );
    put.u32(
        mac_context::STATION_DTIM_INTERVAL,
        mac_context::BEACON_INTERVAL_TU,
    );
    put.u32(
        mac_context::STATION_LISTEN_INTERVAL,
        mac_context::LISTEN_INTERVAL,
    );
    put.u32(
        mac_context::STATION_AID,
        u32::from(context.aid.unwrap_or(0)) & mac_context::AID_MASK,
    );
    out
}

pub fn mac_context_remove() -> [u8; mac_context::BYTES] {
    let mut out = [0u8; mac_context::BYTES];
    let mut put = Put(&mut out);
    put.u32(0, context_id(MAC_ID));
    put.u32(mac_context::ACTION, super::layout::CONTEXT_REMOVE);
    out
}

pub fn binding(action: u32, lmac: u32) -> [u8; binding::BYTES] {
    let mut out = [0u8; binding::BYTES];
    let mut put = Put(&mut out);
    put.u32(0, context_id(PHY_ID));
    put.u32(binding::ACTION, action);
    for slot in 0..binding::MACS_COUNT {
        let value = if slot == 0 {
            context_id(MAC_ID)
        } else {
            CONTEXT_INVALID
        };
        put.u32(binding::MACS + slot * 4, value);
    }
    put.u32(binding::PHY, context_id(PHY_ID));
    put.u32(binding::LMAC, lmac);
    out
}

pub fn add_sta(modify: bool, bssid: Address, aid: u16, queue_mask: u32) -> [u8; add_sta::BYTES] {
    let mut out = [0u8; add_sta::BYTES];
    let mut put = Put(&mut out);
    put.u8(add_sta::ADD_MODIFY, u8::from(modify));
    put.u32(add_sta::MAC_CONTEXT, context_id(MAC_ID));
    if !modify {
        put.raw(add_sta::ADDRESS, &bssid);
    }
    put.u8(add_sta::STATION_ID, STATION_ID);
    put.u32(add_sta::FLAGS_MASK, add_sta::FLAGS_MASK_WIDTH_AND_STREAMS);
    put.u8(add_sta::TYPE, add_sta::TYPE_LINK);
    put.u16(add_sta::AID, aid);
    put.u32(add_sta::QUEUE_MASK, queue_mask);
    out
}

pub fn add_sta_key(key: &InstallKey) -> Option<[u8; add_sta_key::BYTES]> {
    let (offset, group) = match key.kind {
        KeyKind::Pairwise => (add_sta_key::PAIRWISE_OFFSET, false),
        KeyKind::Group => (add_sta_key::GROUP_OFFSET, true),
        KeyKind::Integrity => return None,
    };
    let mut out = [0u8; add_sta_key::BYTES];
    let mut put = Put(&mut out);
    put.u8(add_sta_key::STATION_ID, STATION_ID);
    put.u8(add_sta_key::OFFSET, offset);
    let mut flags = add_sta_key::CIPHER_CCMP
        | add_sta_key::WEP_KEY_MAP
        | ((u16::from(key.index) & 3) << add_sta_key::KEY_ID_SHIFT);
    if group {
        flags |= add_sta_key::MULTICAST;
    }
    put.u16(add_sta_key::FLAGS, flags);
    put.raw(add_sta_key::KEY, &key.key);
    put.u64(add_sta_key::TRANSMIT_COUNTER, 0);
    Some(out)
}

pub fn remove_sta() -> [u8; 4] {
    [STATION_ID, 0, 0, 0]
}

pub fn mcast_filter(bssid: Address) -> [u8; mcast_filter::BYTES] {
    let mut out = [0u8; mcast_filter::BYTES];
    let mut put = Put(&mut out);
    put.u8(mcast_filter::FILTER_OWN, 1);
    put.u8(mcast_filter::PASS_ALL, 1);
    put.raw(mcast_filter::BSSID, &bssid);
    out
}

pub fn session_protection(action: u32) -> [u8; session_protection::BYTES] {
    let mut out = [0u8; session_protection::BYTES];
    let mut put = Put(&mut out);
    put.u32(0, context_id(MAC_ID));
    put.u32(session_protection::ACTION, action);
    put.u32(
        session_protection::CONFIG,
        session_protection::CONFIG_ASSOCIATION,
    );
    put.u32(
        session_protection::DURATION,
        session_protection::DURATION_TU,
    );
    out
}

pub fn scd_queue_add(
    byte_counts: u64,
    descriptors: u64,
    size_code: u32,
    tid: u8,
) -> [u8; scd_queue::BYTES] {
    let mut out = [0u8; scd_queue::BYTES];
    let mut put = Put(&mut out);
    put.u32(scd_queue::OPERATION, scd_queue::ADD);
    put.u32(scd_queue::STATION_MASK, 1 << STATION_ID);
    put.u8(scd_queue::TID, tid);
    put.u32(scd_queue::SIZE_CODE, size_code);
    put.u64(scd_queue::BYTE_COUNT_TABLE, byte_counts);
    put.u64(scd_queue::DESCRIPTORS, descriptors);
    out
}

const RATES_24G: [u8; 16] = [
    1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24, 50, 4, 0x30, 0x48, 0x60, 0x6c,
];
const RATES_5G: [u8; 10] = [1, 8, 0x0c, 0x12, 0x18, 0x24, 0x30, 0x48, 0x60, 0x6c];
const PROBE_HEADER: usize = 24;
const SSID_ELEMENT: [u8; 2] = [0, 0];
const SUBTYPE_PROBE_REQUEST: u8 = 0x40;
const BROADCAST: Address = [0xff; 6];

pub struct ScanRequest<'a> {
    pub address: Address,
    pub channels: &'a [Channel],
}

pub fn scan_request(
    layout: &scan_request::Layout,
    request: &ScanRequest<'_>,
) -> Encoded<{ scan_request::BYTES }> {
    let mut out = [0u8; scan_request::BYTES];
    let mut put = Put(&mut out);
    put.u32(scan_request::PRIORITY, scan_request::PRIORITY_EXT_6);
    put.u16(
        scan_request::GENERAL_FLAGS,
        scan_request::GENERAL_PASS_ALL
            | scan_request::GENERAL_NOTIFY_ITERATION
            | scan_request::GENERAL_ADAPTIVE_DWELL
            | scan_request::GENERAL_FORCE_PASSIVE,
    );
    for lmac in 0..2 {
        put.u8(
            scan_request::GENERAL_ACTIVE_DWELL + lmac,
            scan_request::DWELL_ACTIVE,
        );
        put.u8(
            scan_request::GENERAL_PASSIVE_DWELL + lmac,
            scan_request::DWELL_PASSIVE,
        );
    }
    put.u8(scan_request::GENERAL_ADAPTIVE_2G, scan_request::ADAPTIVE_2G);
    put.u8(scan_request::GENERAL_ADAPTIVE_5G, scan_request::ADAPTIVE_5G);
    put.u8(
        scan_request::GENERAL_ADAPTIVE_SOCIAL,
        scan_request::ADAPTIVE_SOCIAL,
    );
    put.u16(
        scan_request::GENERAL_ADAPTIVE_BUDGET,
        scan_request::ADAPTIVE_BUDGET_TU,
    );
    put.u32(scan_request::GENERAL_PRIORITY, scan_request::PRIORITY_EXT_6);
    put.u8(scan_request::CHANNELS, scan_request::CHANNEL_ORDER);
    let count = request.channels.len().min(layout.channels_max);
    put.u8(scan_request::CHANNELS_COUNT, count as u8);
    put.u8(scan_request::OVERRIDES, scan_request::OVERRIDE_GO_FRIENDLY);
    put.u8(scan_request::OVERRIDES + 1, scan_request::OVERRIDE_SOCIAL);
    for (slot, channel) in request.channels.iter().take(count).enumerate() {
        let at = scan_request::CHANNELS_FIRST + slot * layout.channel_bytes;
        let band = u8::from(channel.band_24g);
        match layout.channel_band {
            scan_request::ChannelBand::Flag => put.u32(
                at + scan_request::CHANNEL_FLAGS,
                u32::from(band) << scan_request::CHANNEL_BAND_SHIFT,
            ),
            scan_request::ChannelBand::Byte(offset) => put.u8(at + offset, band),
        }
        put.u8(at + scan_request::CHANNEL_NUMBER, channel.number);
        if let Some(offset) = layout.channel_psd {
            put.u8(at + offset, scan_request::PSD_UNKNOWN);
        }
        put.u8(at + scan_request::CHANNEL_ITERATIONS, 1);
    }
    put.u8(scan_request::SCHEDULE_ITERATIONS, 1);

    let mut template = [0u8; scan_request::PROBE_BUFFER_BYTES];
    template[0] = SUBTYPE_PROBE_REQUEST;
    template[4..10].copy_from_slice(&BROADCAST);
    template[10..16].copy_from_slice(&request.address);
    template[16..22].copy_from_slice(&BROADCAST);
    template[PROBE_HEADER..PROBE_HEADER + 2].copy_from_slice(&SSID_ELEMENT);
    let mut end = PROBE_HEADER + SSID_ELEMENT.len();
    let head = end;
    template[end..end + RATES_24G.len()].copy_from_slice(&RATES_24G);
    end += RATES_24G.len();
    let rates_24g = (head, end - head);
    let head = end;
    template[end..end + RATES_5G.len()].copy_from_slice(&RATES_5G);
    end += RATES_5G.len();
    let rates_5g = (head, end - head);
    put.raw(scan_request::PROBE_BUFFER, &template[..end]);
    put.u16(scan_request::PROBE_COMMON, end as u16);
    put.u16(scan_request::PROBE_MAC_HEADER, 0);
    put.u16(
        scan_request::PROBE_MAC_HEADER + 2,
        (PROBE_HEADER + 2) as u16,
    );
    for (band, (offset, length)) in [rates_24g, rates_5g].into_iter().enumerate() {
        let at = scan_request::PROBE_BAND_DATA + band * 4;
        put.u16(at, offset as u16);
        put.u16(at + 2, length as u16);
    }
    Encoded {
        bytes: out,
        length: layout.bytes,
    }
}

pub struct TxHead<'a> {
    pub sequence: u16,
    pub length: u16,
    pub header: &'a [u8],
    pub protected: bool,
    pub rate: u32,
}

pub fn tx_head(head: &TxHead<'_>, out: &mut [u8]) -> usize {
    let header = head.header.len();
    let pad = (4 - (header & 3)) & 3;
    out[0] = super::layout::TX_COMMAND.opcode;
    out[1] = 0;
    out[2..4].copy_from_slice(&head.sequence.to_le_bytes());
    let mut put = Put(&mut out[tx_command::HEADER_BYTES..]);
    put.u16(tx_command::LENGTH, head.length);
    let mut flags = tx_command::FLAG_FIXED_RATE;
    if !head.protected {
        flags |= tx_command::FLAG_NO_ENCRYPT;
    }
    put.u16(tx_command::FLAGS, flags);
    let mut offload = ((header / 2) as u32) << tx_command::OFFLOAD_HEADER_SHIFT;
    if pad != 0 {
        offload |= tx_command::OFFLOAD_PAD;
    }
    put.u32(tx_command::OFFLOAD, offload);
    put.u32(tx_command::RATE, head.rate);
    let at = tx_command::HEADER_BYTES + tx_command::BYTES;
    out[at..at + header].copy_from_slice(head.header);
    out[at + header..at + header + pad].fill(0);
    at + header + pad
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::SELF;

    #[test]
    fn header_that_is_not_a_word_multiple_is_zero_padded_to_the_next_word() {
        let header = [0xaau8; 26];
        let mut out = [0u8; 128];
        let used = tx_head(
            &TxHead {
                sequence: 0,
                length: 40,
                header: &header,
                protected: true,
                rate: 0,
            },
            &mut out,
        );
        assert_eq!(used, 4 + 28 + 28);
        assert_eq!(out[32 + 26..used], [0, 0]);
    }

    #[test]
    fn scan_probe_is_an_ieee_80211_probe_request_sourced_from_the_station() {
        let channels = [Channel {
            number: 1,
            band_24g: true,
        }];
        let request = scan_request(
            &scan_request::V17,
            &ScanRequest {
                address: SELF,
                channels: &channels,
            },
        );
        let request = request.as_slice();
        assert_eq!(request[scan_request::CHANNELS_COUNT], 1);
        let probe = scan_request::PROBE_BUFFER;
        assert_eq!(request[probe], 0x40);
        assert_eq!(request[probe + 10..probe + 16], SELF);
    }

    const BOTH_BANDS: [Channel; 2] = [
        Channel {
            number: 1,
            band_24g: true,
        },
        Channel {
            number: 36,
            band_24g: false,
        },
    ];

    fn entry(request: &[u8], slot: usize) -> &[u8] {
        let at = scan_request::CHANNELS_FIRST + slot * scan_request::CHANNEL_BYTES;
        &request[at..at + scan_request::CHANNEL_BYTES]
    }

    #[test]
    fn version_15_channel_entry_carries_the_band_in_its_own_byte_and_no_psd() {
        let request = scan_request(
            &scan_request::V15,
            &ScanRequest {
                address: SELF,
                channels: &BOTH_BANDS,
            },
        );
        assert_eq!(entry(request.as_slice(), 0), [0, 0, 0, 0, 1, 1, 1, 0]);
        assert_eq!(entry(request.as_slice(), 1), [0, 0, 0, 0, 36, 0, 1, 0]);
    }

    #[test]
    fn version_17_channel_entry_carries_the_band_in_the_flags_word_and_a_psd_byte() {
        let request = scan_request(
            &scan_request::V17,
            &ScanRequest {
                address: SELF,
                channels: &BOTH_BANDS,
            },
        );
        assert_eq!(entry(request.as_slice(), 0), [0, 0, 0, 0x40, 1, 0x80, 1, 0]);
        assert_eq!(entry(request.as_slice(), 1), [0, 0, 0, 0, 36, 0x80, 1, 0]);
    }

    #[test]
    fn versions_15_and_17_differ_only_inside_channel_entries() {
        let build = |layout| {
            scan_request(
                layout,
                &ScanRequest {
                    address: SELF,
                    channels: &BOTH_BANDS,
                },
            )
        };
        let (old, new) = (build(&scan_request::V15), build(&scan_request::V17));
        let end = scan_request::CHANNELS_FIRST + 2 * scan_request::CHANNEL_BYTES;
        let (old, new) = (old.as_slice(), new.as_slice());
        assert_eq!(
            old[..scan_request::CHANNELS_FIRST],
            new[..scan_request::CHANNELS_FIRST]
        );
        assert_eq!(old[end..], new[end..]);
    }
}
