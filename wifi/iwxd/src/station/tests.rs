use super::encode::{self, Channel, MacContext, ScanRequest, TxHead};
use super::golden::*;
use super::layout::{
    CONTEXT_ADD, CONTEXT_MODIFY, CONTEXT_REMOVE, LMAC_5G, LMAC_24G, MCC_SOURCE_GET_CURRENT,
    WORLD_DOMAIN, mac_context, nvm_info, rx_mpdu, scan_request,
};
use super::notify::{self, Malformed};
use super::radio::{Firmware, Radio};
use super::receive::Event;
use crate::fake::{Fake, Frame, Options};
use crate::firmware::ucode::Ucode;
use crate::pcie::Error;
use crate::pcie::boot::start;
use crate::pcie::command::Host;
use crate::pcie::device::Device;
use crate::pcie::dma::Arena;
use crate::synthetic;
use core::array::from_fn;
use wifiport::message::{Bind, InstallKey, KeyKind, Refusal, Scan};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn mac(action: u32, aid: Option<u16>) -> MacContext {
    MacContext {
        action,
        address: SELF,
        bssid: BSSID,
        aid,
    }
}

#[test]
fn a_mac_context_encodes_as_the_layout_says_before_and_after_association() {
    assert_eq!(
        encode::mac_context(&mac(CONTEXT_ADD, None)).as_slice(),
        hex(MAC_ADD)
    );
    assert_eq!(
        encode::mac_context(&mac(CONTEXT_MODIFY, Some(7))).as_slice(),
        hex(MAC_ASSOC)
    );
}

#[test]
fn a_mac_context_removal_names_only_the_context_and_the_action() {
    let removal = encode::mac_context_remove();
    assert_eq!(removal.len(), mac_context::BYTES);
    assert_eq!(removal[4..8], CONTEXT_REMOVE.to_le_bytes());
    assert!(removal[8..].iter().all(|byte| *byte == 0));
}

#[test]
fn a_phy_context_encodes_in_both_channel_info_layouts() {
    let channel = Channel {
        number: 6,
        band_24g: true,
    };
    let narrow = encode::phy_context(CONTEXT_ADD, channel, 3, false);
    assert_eq!(narrow.as_slice(), hex(PHY_V3));
    let wide = encode::phy_context(
        CONTEXT_MODIFY,
        Channel {
            number: 36,
            band_24g: false,
        },
        3,
        true,
    );
    assert_eq!(wide.as_slice(), hex(PHY_UHB));
}

#[test]
fn a_binding_names_the_mac_and_phy_and_invalidates_the_other_slots() {
    assert_eq!(
        encode::binding(CONTEXT_ADD, LMAC_24G).as_slice(),
        hex(BINDING)
    );
    assert_eq!(
        encode::binding(CONTEXT_REMOVE, LMAC_5G)[24..],
        1u32.to_le_bytes()
    );
}

#[test]
fn a_station_is_added_for_the_access_point_and_modified_with_its_aid_and_queue() {
    assert_eq!(encode::add_sta(false, BSSID, 0, 0).as_slice(), hex(STA_ADD));
    assert_eq!(
        encode::add_sta(true, BSSID, 7, 1 << 1).as_slice(),
        hex(STA_MODIFY)
    );
}

fn key(kind: KeyKind, index: u8) -> InstallKey {
    InstallKey {
        kind,
        index,
        address: BSSID,
        key: from_fn(|at| 0x40 + at as u8),
    }
}

#[test]
fn pairwise_and_group_keys_encode_with_their_slot_flags_and_the_integrity_key_is_not_sent() {
    assert_eq!(
        encode::add_sta_key(&key(KeyKind::Pairwise, 0))
            .unwrap()
            .as_slice(),
        hex(KEY_PAIRWISE)
    );
    assert_eq!(
        encode::add_sta_key(&key(KeyKind::Group, 1))
            .unwrap()
            .as_slice(),
        hex(KEY_GROUP)
    );
    assert!(encode::add_sta_key(&key(KeyKind::Integrity, 4)).is_none());
}

#[test]
fn a_queue_is_added_with_its_two_tables_and_size_code() {
    let request = encode::scd_queue_add(0x8877_6655_4433_2211, 0x1122_3344_5566_7788, 3, 15);
    assert_eq!(request.as_slice(), hex(SCD_ADD));
}

#[test]
fn the_small_configuration_commands_encode_as_the_layouts_say() {
    assert_eq!(
        encode::session_protection(CONTEXT_ADD).as_slice(),
        hex(SESSION)
    );
    assert_eq!(encode::mcast_filter(BSSID).as_slice(), hex(MCAST));
    assert_eq!(
        encode::mcc_update(WORLD_DOMAIN, MCC_SOURCE_GET_CURRENT).as_slice(),
        hex(MCC)
    );
    assert_eq!(encode::scan_config(3, 3).as_slice(), hex(SCAN_CONFIG));
    assert_eq!(encode::bt_config().as_slice(), hex(BT));
    assert_eq!(encode::soc_configuration().as_slice(), hex(SOC));
    assert_eq!(encode::init_extended_cfg(), 2u32.to_le_bytes());
    assert_eq!(encode::remove_sta(), [0, 0, 0, 0]);
    assert_eq!(encode::dqa_enable(0), [0; 4]);
    assert_eq!(encode::tx_antennas(3), 3u32.to_le_bytes());
}

#[test]
fn a_transmit_head_carries_length_flags_offload_and_rate_before_the_mac_header() {
    let header = [0xaau8; 24];
    let mut out = [0u8; 128];
    let used = encode::tx_head(
        &TxHead {
            sequence: 0x0105,
            length: 60,
            header: &header,
            protected: false,
            rate: 0x4100,
        },
        &mut out,
    );
    assert_eq!(used, 4 + 28 + 24);
    assert_eq!(out[..4], [0x1c, 0, 5, 1]);
    let mut golden = hex(TX_GEN3);
    golden[2] |= 2;
    assert_eq!(out[4..32], golden[..]);
    assert_eq!(out[32..56], header);
}

#[test]
fn a_header_that_is_not_a_multiple_of_four_is_padded_and_flagged() {
    let header = [0xaau8; 26];
    let mut out = [0u8; 128];
    let used = encode::tx_head(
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
    let offload = u32::from_le_bytes(out[8..12].try_into().unwrap());
    assert_eq!(offload, (13 << 8) | (1 << 13));
    assert_eq!(out[6] & 2, 0);
}

#[test]
fn a_scan_request_lists_each_channel_with_its_band_and_a_probe_template() {
    let channels = [
        Channel {
            number: 1,
            band_24g: true,
        },
        Channel {
            number: 36,
            band_24g: false,
        },
    ];
    let request = encode::scan_request(&ScanRequest {
        address: SELF,
        channels: &channels,
    });
    assert_eq!(request.len(), 1940);
    assert_eq!(request[scan_request::CHANNELS_COUNT], 2);
    let first = scan_request::CHANNELS_FIRST;
    assert_eq!(request[first + 4], 1);
    assert_eq!(
        u32::from_le_bytes(request[first..first + 4].try_into().unwrap()),
        1 << 30
    );
    assert_eq!(request[first + 8 + 4], 36);
    assert_eq!(request[first + 8 + 3], 0);
    let flags = u16::from_le_bytes([request[8], request[9]]);
    assert_eq!(flags & (1 << 11), 1 << 11);
    let probe = scan_request::PROBE_BUFFER;
    assert_eq!(request[probe], 0x40);
    assert_eq!(request[probe + 10..probe + 16], SELF);
    let header = scan_request::PROBE_MAC_HEADER;
    assert_eq!(
        u16::from_le_bytes([request[header + 2], request[header + 3]]),
        26
    );
    let bands = scan_request::PROBE_BAND_DATA;
    assert_eq!(u16::from_le_bytes([request[bands], request[bands + 1]]), 26);
    assert_eq!(
        u16::from_le_bytes([request[bands + 2], request[bands + 3]]),
        16
    );
    assert_eq!(
        u16::from_le_bytes([request[bands + 4], request[bands + 5]]),
        42
    );
    assert_eq!(
        u16::from_le_bytes([request[bands + 6], request[bands + 7]]),
        10
    );
}

#[test]
fn a_scan_request_matches_the_layout_byte_for_byte() {
    let channels = [
        Channel {
            number: 1,
            band_24g: true,
        },
        Channel {
            number: 36,
            band_24g: false,
        },
    ];
    let request = encode::scan_request(&ScanRequest {
        address: SELF,
        channels: &channels,
    });
    assert_eq!(request.as_slice(), hex(SCAN_REQUEST));
}

#[test]
fn a_firmware_status_response_parses_and_a_short_one_is_refused() {
    assert_eq!(notify::status(&1u32.to_le_bytes()), Ok(1));
    assert_eq!(notify::status(&[1, 0]), Err(Malformed::Response(2)));
    assert!(notify::failed(0x40 | 1));
    assert!(!notify::failed(5));
}

fn nvm_response() -> Vec<u8> {
    let mut response = vec![0u8; nvm_info::BYTES];
    response[nvm_info::MAC_SKU_FLAGS..nvm_info::MAC_SKU_FLAGS + 4]
        .copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::TX_CHAINS..nvm_info::TX_CHAINS + 4].copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::RX_CHAINS..nvm_info::RX_CHAINS + 4].copy_from_slice(&3u32.to_le_bytes());
    response[nvm_info::LAR_ENABLED] = 1;
    response
}

#[test]
fn an_nvm_response_yields_chains_bands_and_location_awareness() {
    let info = notify::nvm_info(&nvm_response()).unwrap();
    assert_eq!((info.tx_chains, info.rx_chains), (3, 3));
    assert!(info.band_24g && info.band_5g && info.location_aware);
    assert_eq!(
        notify::nvm_info(&nvm_response()[..400]),
        Err(Malformed::NvmInfo(400))
    );
}

#[test]
fn a_regulatory_response_counts_its_channels_and_its_size_must_match() {
    let mut response = vec![0u8; 20 + 8];
    response[4..6].copy_from_slice(b"ZZ".as_slice());
    response[16..20].copy_from_slice(&2u32.to_le_bytes());
    let answer = notify::mcc_response(&response).unwrap();
    assert_eq!((answer.country, answer.channels), (*b"ZZ", 2));
    assert_eq!(
        notify::mcc_response(&response[..24]),
        Err(Malformed::Mcc(24))
    );
}

#[test]
fn a_queue_grant_scan_completion_and_missed_beacons_parse() {
    let mut grant = [0u8; 8];
    grant[..2].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        notify::queue_grant(&grant),
        Ok(notify::QueueGrant {
            queue: 1,
            write_pointer: 0
        })
    );
    let mut done = [0u8; 16];
    assert_eq!(notify::scan_succeeded(&done), Ok(false));
    done[6] = 1;
    assert_eq!(notify::scan_succeeded(&done), Ok(true));
    let mut missed = [0u8; 20];
    missed[8..12].copy_from_slice(&9u32.to_le_bytes());
    assert_eq!(notify::consecutive_missed_beacons(&missed), Ok(9));
}

fn packet(status: u32, flags2: u8, frame: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; rx_mpdu::DESCRIPTOR_BYTES];
    bytes[..2].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    bytes[rx_mpdu::FLAGS2] = flags2;
    bytes[rx_mpdu::STATUS..rx_mpdu::STATUS + 4].copy_from_slice(&status.to_le_bytes());
    bytes[rx_mpdu::ENERGY_A] = 50;
    bytes[rx_mpdu::ENERGY_B] = 44;
    bytes[rx_mpdu::CHANNEL] = 6;
    bytes.extend_from_slice(frame);
    bytes
}

const GOOD: u32 = rx_mpdu::STATUS_CRC_OK | rx_mpdu::STATUS_OVERRUN_OK;

fn data_frame(protected: bool, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x08, if protected { 0x42 } else { 0x02 }, 0, 0];
    frame.extend_from_slice(&SELF);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(body);
    frame
}

#[test]
fn a_received_frame_reports_its_channel_and_the_stronger_chain_as_signal() {
    let frame = data_frame(false, b"payload");
    let mut bytes = packet(GOOD, 0, &frame);
    let mpdu = notify::rx_mpdu(&mut bytes).unwrap();
    assert_eq!(&bytes[mpdu.start..mpdu.end], frame.as_slice());
    assert_eq!((mpdu.channel, mpdu.rssi, mpdu.decrypted), (6, -44, false));
}

#[test]
fn a_frame_with_a_bad_crc_or_a_short_packet_is_dropped() {
    let frame = data_frame(false, b"payload");
    assert!(notify::rx_mpdu(&mut packet(rx_mpdu::STATUS_CRC_OK, 0, &frame)).is_none());
    assert!(notify::rx_mpdu(&mut [0u8; 10]).is_none());
    let mut truncated = packet(GOOD, 0, &frame);
    truncated.truncate(truncated.len() - 3);
    assert!(notify::rx_mpdu(&mut truncated).is_none());
}

#[test]
fn padding_after_the_header_is_removed() {
    let frame = data_frame(false, b"payload");
    let mut padded = frame[..24].to_vec();
    padded.extend_from_slice(&[0xee, 0xee]);
    padded.extend_from_slice(&frame[24..]);
    let mut bytes = packet(GOOD, rx_mpdu::FLAGS2_PAD, &padded);
    let mpdu = notify::rx_mpdu(&mut bytes).unwrap();
    assert_eq!(&bytes[mpdu.start..mpdu.end], frame.as_slice());
}

#[test]
fn a_frame_the_firmware_decrypted_loses_its_ccmp_header_and_mic_and_the_protected_bit() {
    let mut body = vec![1, 0, 0, 0x20, 0, 0, 0, 0];
    body.extend_from_slice(b"payload");
    body.extend_from_slice(&[0xaa; 8]);
    let sealed = data_frame(true, &body);
    let status =
        GOOD | rx_mpdu::STATUS_ENCRYPTION_CCMP | rx_mpdu::STATUS_DECRYPTED | rx_mpdu::STATUS_MIC_OK;
    let mut bytes = packet(status, 0, &sealed);
    let mpdu = notify::rx_mpdu(&mut bytes).unwrap();
    assert!(mpdu.decrypted);
    assert_eq!(
        &bytes[mpdu.start..mpdu.end],
        data_frame(false, b"payload").as_slice()
    );
}

#[test]
fn a_protected_frame_that_failed_its_mic_is_dropped() {
    let sealed = data_frame(true, &[0u8; 24]);
    let status = GOOD | rx_mpdu::STATUS_ENCRYPTION_CCMP | rx_mpdu::STATUS_DECRYPTED;
    assert!(notify::rx_mpdu(&mut packet(status, 0, &sealed)).is_none());
}

struct Bench {
    fake: Fake,
    radio: Radio,
}

const FIRMWARE: Firmware = Firmware {
    ultra_high_band: false,
    phy_context: Some(3),
    scan_request: Some(17),
    scd_queue: Some(3),
    tx_notification: Some(7),
};

fn start_radio(firmware: Firmware) -> (Fake, Result<Radio, Error>) {
    let mut fake = Fake::new(Options {
        station: true,
        nvm_info: nvm_response(),
        ..Options::synthetic()
    });
    fake.set_register(
        0x388,
        u32::from_be_bytes([SELF[0], SELF[1], SELF[2], SELF[3]]),
    );
    fake.set_register(0x38c, u32::from_be_bytes([0, 0, SELF[4], SELF[5]]));
    let mut arena = Arena::new(16 << 20);
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let running = start(&mut fake, &mut arena, &ucode).unwrap();
    let radio = Radio::start(&mut fake, Host::new(running), &mut arena, firmware);
    (fake, radio)
}

fn bench() -> Bench {
    let (fake, radio) = start_radio(FIRMWARE);
    Bench {
        fake,
        radio: radio.unwrap(),
    }
}

fn sent(bench: &Bench) -> Vec<(u8, u8)> {
    bench
        .fake
        .received
        .iter()
        .map(|command| (command.group, command.command))
        .collect()
}

fn run(bench: &mut Bench, mut seen: impl FnMut(Event<'_>)) {
    bench.fake.wait_interrupt(10_000);
    bench.radio.acknowledge(&mut bench.fake).unwrap();
    bench.radio.poll(&mut bench.fake, &mut seen).unwrap();
}

fn auth_frame() -> Vec<u8> {
    let mut frame = vec![0xb0, 0, 0, 0];
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&SELF);
    frame.extend_from_slice(&BSSID);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&[0, 0, 1, 0, 0, 0]);
    frame
}

fn bind(aid: u16) -> Bind {
    Bind {
        bssid: BSSID,
        aid,
        open: false,
    }
}

#[test]
fn the_station_comes_up_through_the_documented_command_order_and_reads_its_address() {
    let bench = bench();
    assert_eq!(
        sent(&bench),
        vec![
            (2, 0x03),
            (0xc, 0x00),
            (0xc, 0x02),
            (1, 0x98),
            (1, 0x9b),
            (2, 0x01),
            (5, 0x00),
            (1, 0xc8),
            (1, 0x0c),
        ]
    );
    assert_eq!(bench.radio.address(), SELF);
    let steps: Vec<&[u8]> = bench.fake.reports.iter().map(|(step, _)| *step).collect();
    for name in [
        &b"init"[..],
        b"nvm",
        b"hardware-address",
        b"tx-antennas",
        b"regulatory",
        b"scan-config",
    ] {
        assert!(steps.contains(&name), "{}", String::from_utf8_lossy(name));
    }
    assert!(
        bench.fake.violations.is_empty(),
        "{:?}",
        bench.fake.violations
    );
}

#[test]
fn a_firmware_whose_scan_command_has_another_version_stops_the_bring_up_and_says_which() {
    let (fake, radio) = start_radio(Firmware {
        scan_request: Some(14),
        ..FIRMWARE
    });
    assert_eq!(radio.err(), Some(Error::Version(14)));
    assert!(fake.details.contains(&(&b"version-scan-request"[..], 14)));
    assert!(fake.received.is_empty());
}

#[test]
fn a_card_with_no_valid_address_stops_the_bring_up() {
    let mut fake = Fake::new(Options {
        station: true,
        nvm_info: nvm_response(),
        ..Options::synthetic()
    });
    let mut arena = Arena::new(16 << 20);
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let running = start(&mut fake, &mut arena, &ucode).unwrap();
    let result = Radio::start(&mut fake, Host::new(running), &mut arena, FIRMWARE);
    assert_eq!(result.err(), Some(Error::NoAddress));
    assert!(
        fake.reports
            .contains(&(&b"hardware-address"[..], &b"no valid hardware address"[..]))
    );
}

#[test]
fn a_scan_reaches_the_firmware_as_one_request_and_ends_with_one_done_event() {
    let mut bench = bench();
    let before = bench.fake.received.len();
    bench
        .radio
        .start_scan(
            &mut bench.fake,
            &Scan {
                channel: 0,
                dwell_ms: 50,
            },
        )
        .unwrap();
    let request = &bench.fake.received[before];
    assert_eq!((request.group, request.command), (1, 0x0d));
    assert_eq!(request.payload.len(), scan_request::BYTES);
    assert!(bench.radio.deadline_us().is_some());
    assert_eq!(
        bench
            .radio
            .start_scan(
                &mut bench.fake,
                &Scan {
                    channel: 0,
                    dwell_ms: 50
                }
            )
            .unwrap_err(),
        Refusal::Busy
    );
    let mut done = Vec::new();
    run(&mut bench, |event| {
        if let Event::ScanDone { completed } = event {
            done.push(completed);
        }
    });
    assert_eq!(done, vec![true]);
    assert!(bench.radio.deadline_us().is_none());
    assert!(bench.fake.reports.contains(&(&b"scan"[..], &b"ok"[..])));
}

#[test]
fn a_scan_of_one_channel_outside_the_plan_is_refused_before_any_command() {
    let mut bench = bench();
    let before = bench.fake.received.len();
    let refused = bench.radio.start_scan(
        &mut bench.fake,
        &Scan {
            channel: 200,
            dwell_ms: 50,
        },
    );
    assert_eq!(refused, Err(Refusal::NoChannel));
    assert_eq!(bench.fake.received.len(), before);
}

#[test]
fn a_failed_scan_completion_reports_not_completed() {
    let mut bench = bench();
    bench.fake.options.scan_status = 2;
    bench
        .radio
        .start_scan(
            &mut bench.fake,
            &Scan {
                channel: 6,
                dwell_ms: 50,
            },
        )
        .unwrap();
    let mut done = Vec::new();
    run(&mut bench, |event| {
        if let Event::ScanDone { completed } = event {
            done.push(completed);
        }
    });
    assert_eq!(done, vec![false]);
    assert!(bench.fake.reports.contains(&(&b"scan"[..], &b"error"[..])));
}

fn join(bench: &mut Bench) {
    bench.radio.tune(&mut bench.fake, 6).unwrap();
    bench.radio.bind(&mut bench.fake, &bind(0)).unwrap();
    bench.radio.bind(&mut bench.fake, &bind(7)).unwrap();
}

#[test]
fn a_join_adds_phy_mac_binding_station_queue_then_modifies_mac_and_station_on_association() {
    let mut bench = bench();
    let before = bench.fake.received.len();
    join(&mut bench);
    let ids: Vec<(u8, u8)> = sent(&bench)[before..].to_vec();
    assert_eq!(
        ids,
        vec![
            (1, 0x08),
            (1, 0x28),
            (1, 0x2b),
            (1, 0x18),
            (5, 0x17),
            (3, 0x05),
            (1, 0x28),
            (1, 0x18),
            (1, 0xd0),
        ]
    );
    let phy = &bench.fake.received[before];
    assert_eq!(
        phy.payload,
        encode::phy_context(
            CONTEXT_ADD,
            Channel {
                number: 6,
                band_24g: true
            },
            3,
            false
        )
        .as_slice()
    );
    let assoc = &bench.fake.received[before + 6];
    assert_eq!(assoc.payload, hex(MAC_ASSOC));
    let steps: Vec<&[u8]> = bench.fake.reports.iter().map(|(step, _)| *step).collect();
    for name in [&b"phy"[..], b"mac", b"binding", b"sta", b"txq", b"assoc"] {
        assert!(steps.contains(&name), "{}", String::from_utf8_lossy(name));
    }
    assert!(
        bench.fake.violations.is_empty(),
        "{:?}",
        bench.fake.violations
    );
}

#[test]
fn a_second_channel_modifies_the_phy_context_and_a_bind_without_a_channel_is_refused() {
    let mut bench = bench();
    assert_eq!(
        bench.radio.bind(&mut bench.fake, &bind(0)),
        Err(Error::NotTuned)
    );
    bench.radio.tune(&mut bench.fake, 6).unwrap();
    bench.radio.tune(&mut bench.fake, 11).unwrap();
    let phy: Vec<_> = bench
        .fake
        .received
        .iter()
        .filter(|command| command.command == 0x08 && command.group == 1)
        .collect();
    assert_eq!(phy[0].payload[4..8], CONTEXT_ADD.to_le_bytes());
    assert_eq!(phy[1].payload[4..8], CONTEXT_MODIFY.to_le_bytes());
}

#[test]
fn pairwise_and_group_keys_reach_the_firmware_and_the_integrity_key_does_not() {
    let mut bench = bench();
    join(&mut bench);
    let before = bench.fake.received.len();
    for key in [
        key(KeyKind::Pairwise, 0),
        key(KeyKind::Group, 1),
        key(KeyKind::Integrity, 4),
    ] {
        bench.radio.install_key(&mut bench.fake, &key).unwrap();
    }
    let keys = &bench.fake.received[before..];
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0].payload, hex(KEY_PAIRWISE));
    assert_eq!(keys[1].payload, hex(KEY_GROUP));
}

#[test]
fn a_key_without_a_bound_station_is_refused() {
    let mut bench = bench();
    assert_eq!(
        bench
            .radio
            .install_key(&mut bench.fake, &key(KeyKind::Pairwise, 0)),
        Err(Error::NotBound)
    );
}

#[test]
fn a_transmitted_frame_reaches_the_queue_as_command_header_mac_header_and_payload() {
    let mut bench = bench();
    join(&mut bench);
    let frame = auth_frame();
    bench.radio.transmit(&mut bench.fake, &frame).unwrap();
    let sent = &bench.fake.transmitted[0];
    assert_eq!((sent.queue, sent.index), (1, 0));
    assert_eq!(sent.bytes[..4], [0x1c, 0, 0, 1]);
    assert_eq!(sent.bytes[32..56], frame[..24]);
    assert_eq!(sent.bytes[56..], frame[24..]);
    let length = u16::from_le_bytes([sent.bytes[4], sent.bytes[5]]);
    assert_eq!(usize::from(length), frame.len());
    assert_eq!(usize::from(sent.byte_count), frame.len());
    assert!(bench.fake.reports.contains(&(&b"tx"[..], &b"ok"[..])));
    assert!(
        bench.fake.violations.is_empty(),
        "{:?}",
        bench.fake.violations
    );
}

#[test]
fn a_frame_before_any_binding_is_refused_and_a_full_queue_frees_on_the_firmware_response() {
    let mut bench = bench();
    assert_eq!(
        bench.radio.transmit(&mut bench.fake, &auth_frame()),
        Err(Error::NotBound)
    );
    join(&mut bench);
    let mut accepted = 0;
    while bench.radio.transmit(&mut bench.fake, &auth_frame()).is_ok() {
        accepted += 1;
    }
    assert_eq!(accepted, 63);
    run(&mut bench, |_| {});
    run(&mut bench, |_| {});
    assert!(bench.radio.transmit(&mut bench.fake, &auth_frame()).is_ok());
}

#[test]
fn a_frame_the_firmware_delivers_reaches_the_station_with_its_channel_and_signal() {
    let mut bench = bench();
    let frame = data_frame(false, b"payload");
    bench.fake.push_notification(Frame {
        group: 0,
        command: 0xc1,
        sequence: 0x8000,
        payload: packet(GOOD, 0, &frame),
    });
    let mut received = Vec::new();
    run(&mut bench, |event| {
        if let Event::Frame(frame) = event {
            received.push((frame.data.to_vec(), frame.channel, frame.rssi));
        }
    });
    assert_eq!(received, vec![(frame, 6, -44)]);
    assert!(bench.fake.reports.contains(&(&b"rx"[..], &b"ok"[..])));
}

#[test]
fn missed_beacons_below_the_threshold_are_ignored_and_beyond_it_a_bound_link_is_lost() {
    let mut bench = bench();
    join(&mut bench);
    let notify = |count: u32| {
        let mut payload = vec![0u8; 20];
        payload[8..12].copy_from_slice(&count.to_le_bytes());
        Frame {
            group: 3,
            command: 0xf6,
            sequence: 0x8000,
            payload,
        }
    };
    let mut lost = 0;
    bench.fake.push_notification(notify(3));
    run(&mut bench, |event| {
        lost += usize::from(event == Event::BeaconLoss)
    });
    assert_eq!(lost, 0);
    bench.fake.push_notification(notify(9));
    run(&mut bench, |event| {
        lost += usize::from(event == Event::BeaconLoss)
    });
    assert_eq!(lost, 1);
    assert!(
        bench
            .fake
            .reports
            .contains(&(&b"link"[..], &b"beacon-loss"[..]))
    );
}

#[test]
fn unbinding_removes_queue_station_binding_and_mac_in_that_order_and_allows_a_new_join() {
    let mut bench = bench();
    join(&mut bench);
    let before = bench.fake.received.len();
    bench.radio.unbind(&mut bench.fake);
    let ids: Vec<(u8, u8)> = sent(&bench)[before..].to_vec();
    assert_eq!(ids, vec![(5, 0x17), (1, 0x19), (1, 0x2b), (1, 0x28)]);
    assert_eq!(bench.fake.received[before].payload[..4], 1u32.to_le_bytes());
    bench.radio.bind(&mut bench.fake, &bind(0)).unwrap();
    assert!(bench.radio.transmit(&mut bench.fake, &auth_frame()).is_ok());
}

#[test]
fn associating_an_access_point_that_was_never_attached_is_refused() {
    let mut bench = bench();
    bench.radio.tune(&mut bench.fake, 6).unwrap();
    assert_eq!(
        bench.radio.bind(&mut bench.fake, &bind(7)),
        Err(Error::NotBound)
    );
}

#[test]
fn the_hardware_address_is_the_register_bytes_flipped() {
    assert_eq!(
        super::radio::hardware_address(0x1122_3344, 0x0000_5566),
        [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]
    );
}

#[test]
fn a_reply_that_matches_no_command_is_reported_and_does_not_stop_the_receive_path() {
    let mut bench = bench();
    bench.fake.push_notification(Frame {
        group: 0,
        command: 0x42,
        sequence: 5,
        payload: vec![],
    });
    let frame = data_frame(false, b"payload");
    bench.fake.push_notification(Frame {
        group: 0,
        command: 0xc1,
        sequence: 0x8000,
        payload: packet(GOOD, 0, &frame),
    });
    let mut received = 0;
    for _ in 0..2 {
        run(&mut bench, |event| {
            received += usize::from(matches!(event, Event::Frame(_)))
        });
    }
    assert_eq!(received, 1);
    assert!(
        bench
            .fake
            .reports
            .contains(&(&b"rx"[..], &b"response matches no command"[..]))
    );
}

#[test]
fn a_notification_the_firmware_sends_in_the_long_group_is_read_as_the_old_command() {
    let mut bench = bench();
    let frame = data_frame(false, b"payload");
    bench.fake.push_notification(Frame {
        group: 1,
        command: 0xc1,
        sequence: 0x8000,
        payload: packet(GOOD, 0, &frame),
    });
    let mut received = 0;
    run(&mut bench, |event| {
        received += usize::from(matches!(event, Event::Frame(_)))
    });
    assert_eq!(received, 1);
}
