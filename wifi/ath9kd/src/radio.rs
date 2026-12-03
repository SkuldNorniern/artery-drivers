use crate::calib::Calibration;
use crate::channel::{self, Channel};
use crate::chip::{self, Chip};
use crate::eeprom::{self, Eeprom, board, power};
use crate::error::Error;
use crate::htc;
use crate::ini::{self, ChannelMode, TxGain};
use crate::keys::{CCMP_KEY_BYTES, KeyCache, Slot};
use crate::mac::{self, queues};
use crate::reset;
use crate::rx;
use crate::station;
use crate::stream::{self, Deframer};
use crate::transport::Transport;
use crate::tx::{self, Endpoints, Key, Station};
use crate::wmi::{self, Command, Wmi};

const PHY_SPECTRAL_SCAN: u32 = 0x9910;
const PHY_RF_CONTROL_3: u32 = 0x9828;
const END_TO_ADC_ON: u32 = 0xFF00_0000;
const REVISION_1_0: u32 = 0;
const POWER_LIMIT_HALF_DB: u8 = 40;
const MODE_11NG: u16 = 1;
const STATION_ID_HIGH_BASE_RATE_MASK: u32 = mac::STA_BASE_RATE_11B;

const EVENT_BYTES: usize = 128;
const CONTROL_ENDPOINT: u8 = 0;
const FRAME_BYTES: usize = 2400 + 64;
const STREAM_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Poll {
    pub beacon_missed: bool,
    pub fatal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received<'a> {
    pub channel: u8,
    pub status: rx::Status,
    pub frame: &'a [u8],
}

pub struct Radio<T> {
    pub wmi: Wmi<T>,
    pub chip: Chip,
    pub eeprom: Eeprom,
    pub address: [u8; 6],
    channel: Option<Channel>,
    first_reset: bool,
    calibration: Option<Calibration>,
    bssid: [u8; 6],
    aid: u16,
    endpoints: Endpoints,
    deframer: Deframer,
    keys: KeyCache,
    scratch: [u8; FRAME_BYTES],
    stream: [u8; STREAM_BYTES],
    cookie: u8,
    bound: bool,
}

impl<T: Transport> Radio<T> {
    pub fn open(mut wmi: Wmi<T>, endpoints: Endpoints) -> Result<Self, Error> {
        let chip = chip::identify(&mut wmi)?;
        reset::power_on(&mut wmi)?;
        reset::wake(&mut wmi)?;
        let eeprom = eeprom::read(&mut wmi)?;
        let address = eeprom.mac_address();
        Ok(Self {
            wmi,
            chip,
            eeprom,
            address,
            channel: None,
            first_reset: true,
            calibration: None,
            bssid: [0; 6],
            aid: 0,
            endpoints,
            deframer: Deframer::new(),
            keys: KeyCache::new(),
            scratch: [0; FRAME_BYTES],
            stream: [0; STREAM_BYTES],
            cookie: 0,
            bound: false,
        })
    }

    pub const fn channel(&self) -> Option<Channel> {
        self.channel
    }

    pub fn set_association(&mut self, bssid: [u8; 6], aid: u16) -> Result<(), Error> {
        self.bssid = bssid;
        self.aid = aid;
        mac::station_address(&mut self.wmi, self.address, bssid, aid)
    }

    pub fn tune(&mut self, channel: Channel, now: u64) -> Result<(), Error> {
        let first = self.first_reset;
        let wmi = &mut self.wmi;
        if first {
            wmi.send(Command::FlushReceive, &[])?;
        } else {
            wmi.send(Command::DisableInterrupts, &[])?;
            wmi.send(Command::DrainTransmitAll, &[])?;
            wmi.send(Command::StopReceive, &[])?;
        }
        reset::wake(wmi)?;
        let antenna = wmi.read(mac::DEFAULT_ANTENNA)?.max(1);
        let base_rate = wmi.read(mac::STATION_ID_HIGH)? & STATION_ID_HIGH_BASE_RATE_MASK;
        let led = mac::led_state(wmi)?;
        reset::deactivate_phy(wmi)?;
        reset::chip_reset(wmi, self.first_reset)?;
        self.first_reset = false;
        let gain = TxGain::from_eeprom(self.eeprom.tx_gain_kind());
        ini::load(
            wmi,
            ChannelMode {
                five_ghz: false,
                ht40: false,
            },
            gain,
        )?;
        if self.chip.revision == REVISION_1_0 {
            wmi.set(PHY_SPECTRAL_SCAN, 1)?;
            wmi.field(PHY_RF_CONTROL_3, END_TO_ADC_ON, 0xA)?;
        }
        mac::override_ini(wmi)?;
        mac::channel_registers(wmi)?;
        mac::chain_masks(wmi)?;
        power::apply(wmi, &self.eeprom, channel.frequency(), POWER_LIMIT_HALF_DB)?;
        mac::rf_mode(wmi)?;
        mac::management_mute(wmi)?;
        channel::delta_slope(wmi, channel)?;
        board::apply(wmi, &self.eeprom)?;
        mac::station_address(wmi, self.address, self.bssid, self.aid)?;
        mac::operating_mode(wmi, base_rate, antenna)?;
        channel::synthesizer(wmi, channel)?;
        queues::program(wmi)?;
        mac::interrupt_masks(wmi, 0)?;
        mac::qos(wmi)?;
        mac::global_settings(wmi)?;
        mac::preserve_sequence(wmi)?;
        mac::dma(wmi)?;
        reset::init_baseband(wmi)?;
        self.calibration = Some(Calibration::init(wmi, now)?);
        mac::led_config(wmi, led)?;
        wmi.send(Command::SetMode, &MODE_11NG.to_be_bytes())?;
        if first {
            wmi.send(Command::Initialize, &[])?;
        }
        wmi.send(Command::StartReceive, &[])?;
        mac::enable_receive(wmi)?;
        mac::receive_filter(wmi)?;
        mac::start_pcu_receive(wmi)?;
        if first {
            station::update_capabilities(wmi, mac::CHAIN_MASK as u8)?;
        }
        wmi.send(Command::EnableInterrupts, &[])?;
        self.channel = Some(channel);
        Ok(())
    }

    pub fn tick(&mut self, now: u64) -> Result<(), Error> {
        match &mut self.calibration {
            Some(calibration) => calibration.tick(&mut self.wmi, now),
            None => Ok(()),
        }
    }

    pub fn deadline(&self) -> Option<u64> {
        self.calibration.as_ref().map(Calibration::deadline)
    }
}

impl<T: Transport> Radio<T> {
    pub fn attach(&mut self) -> Result<(), Error> {
        station::create_vif(&mut self.wmi, self.address)?;
        station::create_vif_node(&mut self.wmi, self.address)
    }

    pub fn bind(&mut self, bssid: [u8; 6], aid: u16, rates: &[u8]) -> Result<(), Error> {
        station::create_access_point(&mut self.wmi, bssid)?;
        station::set_rates(&mut self.wmi, rates)?;
        self.set_association(bssid, aid)?;
        self.bound = true;
        Ok(())
    }

    pub fn unbind(&mut self) -> Result<(), Error> {
        if self.bound {
            station::remove_access_point(&mut self.wmi, self.bssid)?;
        }
        self.keys.clear(&mut self.wmi)?;
        self.bound = false;
        self.set_association([0; 6], 0)
    }

    pub fn install_key(
        &mut self,
        slot: Slot,
        key: &[u8; CCMP_KEY_BYTES],
        peer: [u8; 6],
    ) -> Result<usize, Error> {
        self.keys.install(&mut self.wmi, slot, key, peer)
    }

    pub fn remove_keys(&mut self) -> Result<(), Error> {
        self.keys.clear(&mut self.wmi)
    }

    pub fn transmit(&mut self, frame: &[u8], key: Key) -> Result<(), Error> {
        let to_access_point = self.bound && frame.get(4..10) == Some(&self.bssid[..]);
        let station = Station {
            node: if to_access_point {
                station::ACCESS_POINT_NODE
            } else {
                station::VIF_NODE
            },
            vif: station::VIF,
        };
        self.cookie = self.cookie.wrapping_add(1);
        let mut htc = [0u8; FRAME_BYTES];
        let length = tx::build(frame, station, self.endpoints, key, self.cookie, &mut htc)?;
        let total = stream::frame(&htc[..length], &mut self.stream)?;
        self.wmi
            .transport()
            .bulk_out(&self.stream[..total])
            .map_err(Error::Transport)
    }

    pub fn poll<F: FnMut(Received<'_>)>(&mut self, mut deliver: F) -> Result<Poll, Error> {
        let channel = self.channel.map_or(0, Channel::number);
        let wmi_endpoint = self.wmi.endpoint();
        let Self {
            wmi,
            deframer,
            scratch,
            ..
        } = self;
        let ignored = [CONTROL_ENDPOINT, wmi_endpoint];
        while wmi
            .transport()
            .bulk_in(&mut |transfer| {
                let _ = deframer.push(transfer, |packet| {
                    if let Ok(Some((status, frame))) = rx::from_htc(packet, scratch, &ignored) {
                        deliver(Received {
                            channel,
                            status,
                            frame,
                        });
                    }
                });
            })
            .map_err(Error::Transport)?
        {}
        let mut poll = Poll::default();
        let mut buffer = [0u8; EVENT_BYTES];
        loop {
            let length = wmi
                .transport()
                .event_in(&mut buffer)
                .map_err(Error::Transport)?;
            if length == 0 {
                break;
            }
            let Ok(frame) = htc::decode(&buffer[..length]) else {
                continue;
            };
            if frame.endpoint != wmi_endpoint {
                continue;
            }
            match wmi::decode(frame.payload).map(|reply| reply.command) {
                Ok(wmi::EVENT_BEACON_MISS) => poll.beacon_missed = true,
                Ok(wmi::EVENT_FATAL) => poll.fatal = true,
                _ => {}
            }
        }
        Ok(poll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::Channel;
    use crate::chip::Chip;
    use crate::error::Error;
    use crate::fake::{Device, Op};
    use crate::fixtures::{connected, opened, ready_device};
    use crate::keys::Slot;
    use crate::tx::{Endpoints, Key};
    use std::vec;
    use std::vec::Vec;

    const ENDPOINTS: Endpoints = Endpoints {
        management: 6,
        data: 9,
    };

    fn commands(device: &Device) -> Vec<u16> {
        device
            .state()
            .sent
            .iter()
            .filter(|frame| frame[0] == 2 && frame.len() >= 10)
            .map(|frame| u16::from_be_bytes([frame[8], frame[9]]))
            .collect()
    }

    fn tuned(number: u8) -> Device {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .tune(Channel::new(number).expect("channel"), 0)
            .expect("tune");
        device
    }

    fn stream_around(htc_endpoint: u8, status_and_frame: &[u8]) -> Vec<u8> {
        let mut htc_frame = vec![htc_endpoint, 0];
        htc_frame.extend_from_slice(&(status_and_frame.len() as u16).to_be_bytes());
        htc_frame.extend_from_slice(&[0; 4]);
        htc_frame.extend_from_slice(status_and_frame);
        let mut stream = (htc_frame.len() as u16).to_le_bytes().to_vec();
        stream.extend_from_slice(&0x4E00u16.to_le_bytes());
        stream.extend_from_slice(&htc_frame);
        stream.resize(stream.len().next_multiple_of(4), 0);
        stream
    }

    fn received_beacon() -> Vec<u8> {
        let mut frame = vec![0u8; 36];
        frame[0] = 0x80;
        let mut payload = vec![0u8; 40];
        payload[8..10].copy_from_slice(&36u16.to_be_bytes());
        payload[12] = (-48i8) as u8;
        payload[19] = 0xFF;
        payload.extend_from_slice(&frame);
        payload
    }

    fn probe_request(destination: [u8; 6]) -> Vec<u8> {
        let mut frame = vec![0u8; 30];
        frame[0] = 0x40;
        frame[4..10].copy_from_slice(&destination);
        frame
    }

    #[test]
    fn open_identifies_the_chip_and_takes_the_station_address_from_the_eeprom() {
        let device = ready_device();
        let radio = opened(&device);
        assert_eq!(
            radio.chip,
            Chip {
                version: 0x140,
                revision: 1
            }
        );
        assert_eq!(radio.address, [2, 0, 0, 0, 0, 7]);
        assert_eq!(radio.channel(), None);
    }

    #[test]
    fn open_refuses_a_chip_that_is_not_an_ar9271() {
        let device = ready_device();
        device.state().registers.insert(0x4020, 0xC2);
        let wmi = connected(&device);
        assert!(matches!(
            Radio::open(wmi, ENDPOINTS),
            Err(Error::Chip { .. })
        ));
    }

    #[test]
    fn tune_flushes_receive_first_and_re_enables_interrupts_last() {
        let device = ready_device();
        let mut radio = opened(&device);
        let before = commands(&device).len();
        radio
            .tune(Channel::new(6).expect("channel"), 0)
            .expect("tune");
        let sent = commands(&device)[before..].to_vec();
        assert_eq!(sent[..1], [14]);
        assert_eq!(sent[sent.len() - 1], 5);
        assert_eq!(sent[sent.len() - 2], 24);
        assert!(sent.contains(&15) && sent.contains(&6) && sent.contains(&12));
        assert_eq!(radio.channel(), Channel::new(6));
    }

    #[test]
    fn cck_spreading_is_enabled_only_on_channel_14() {
        assert_eq!(tuned(6).state().registers[&0xA204] & 0x10, 0);
        assert_eq!(tuned(14).state().registers[&0xA204] & 0x10, 0x10);
    }

    #[test]
    fn tune_writes_the_station_address_little_endian_and_leaves_no_association() {
        let state = tuned(1);
        let state = state.state();
        assert_eq!(state.registers[&0x8000], u32::from_le_bytes([2, 0, 0, 0]));
        assert_eq!(state.registers[&0x8004] & 0xFFFF, 0x0700);
        assert_eq!(state.registers[&0x8008], 0);
        assert_eq!(state.registers[&0x800C], 0);
    }

    #[test]
    fn association_is_rewritten_after_every_chip_reset() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .set_association([1, 2, 3, 4, 5, 6], 5)
            .expect("association");
        radio
            .tune(Channel::new(11).expect("channel"), 0)
            .expect("tune");
        let state = device.state();
        assert_eq!(state.registers[&0x8008], u32::from_le_bytes([1, 2, 3, 4]));
        assert_eq!(state.registers[&0x800C], 0x0005_0000 | 0x0605);
    }

    #[test]
    fn only_the_first_tune_gates_the_mac_through_the_power_down_control() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .tune(Channel::new(1).expect("channel"), 0)
            .expect("first");
        let writes = |device: &Device| {
            device
                .state()
                .trace
                .iter()
                .filter(|op| matches!(op, Op::Write(0x5_0044, _)))
                .count()
        };
        assert_eq!(writes(&device), 2);
        radio
            .tune(Channel::new(6).expect("channel"), 0)
            .expect("second");
        assert_eq!(writes(&device), 2);
    }

    #[test]
    fn tune_reports_the_register_that_never_settles() {
        let device = ready_device();
        device.state().clears.clear();
        let mut radio = opened(&device);
        assert_eq!(
            radio.tune(Channel::new(1).expect("channel"), 0),
            Err(Error::Timeout(0x9860))
        );
        assert_eq!(radio.channel(), None);
    }

    #[test]
    fn calibration_deadline_is_one_second_after_tuning_and_is_re_armed_on_tick() {
        let device = ready_device();
        let mut radio = opened(&device);
        assert_eq!(radio.deadline(), None);
        radio
            .tune(Channel::new(1).expect("channel"), 50)
            .expect("tune");
        assert_eq!(radio.deadline(), Some(1050));
        radio.tick(2000).expect("tick");
        assert_eq!(radio.deadline(), Some(3000));
    }

    #[test]
    fn attach_creates_the_station_interface_before_its_node() {
        let device = ready_device();
        let mut radio = opened(&device);
        let before = commands(&device).len();
        radio.attach().expect("attach");
        assert_eq!(commands(&device)[before..], [19, 16]);
    }

    #[test]
    fn bind_creates_the_access_point_node_before_rates_and_association() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .tune(Channel::new(6).expect("channel"), 0)
            .expect("tune");
        let before = commands(&device).len();
        radio
            .bind([1, 2, 3, 4, 5, 6], 3, &[2, 4, 11, 22])
            .expect("bind");
        assert_eq!(commands(&device)[before..], [16, 23, 21, 32]);
    }

    #[test]
    fn unbind_clears_the_pairwise_key_slot_and_the_association() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio.bind([1, 2, 3, 4, 5, 6], 3, &[2]).expect("bind");
        radio
            .install_key(Slot::Pairwise, &[7; 16], [1, 2, 3, 4, 5, 6])
            .expect("key");
        radio.unbind().expect("unbind");
        let state = device.state();
        assert_eq!(state.registers[&(0x8800 + 32 * 4 + 20)], 7);
        assert_eq!(state.registers[&0x800C], 0);
    }

    #[test]
    fn management_frames_before_binding_go_through_the_interface_node() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .transmit(&probe_request([0xFF; 6]), Key::Clear)
            .expect("transmit");
        assert_eq!(device.state().bulk_sent[0][12], 0);
    }

    #[test]
    fn frames_to_the_bound_access_point_use_its_node() {
        let device = ready_device();
        let mut radio = opened(&device);
        let bssid = [1, 2, 3, 4, 5, 6];
        radio.bind(bssid, 3, &[2]).expect("bind");
        radio
            .transmit(&probe_request(bssid), Key::Clear)
            .expect("transmit");
        assert_eq!(device.state().bulk_sent[0][12], 1);
    }

    #[test]
    fn received_frames_are_delivered_with_the_channel_and_signal() {
        let device = ready_device();
        let mut radio = opened(&device);
        radio
            .tune(Channel::new(11).expect("channel"), 0)
            .expect("tune");
        device
            .state()
            .bulk_inbox
            .push_back(stream_around(9, &received_beacon()));
        let mut seen = Vec::new();
        radio
            .poll(|received| {
                seen.push((received.channel, received.status.rssi, received.frame.len()))
            })
            .expect("poll");
        assert_eq!(seen, [(11, -48, 36)]);
    }

    #[test]
    fn bulk_frames_on_the_control_and_wmi_endpoints_are_not_delivered() {
        let device = ready_device();
        let mut radio = opened(&device);
        for endpoint in [0, 2] {
            device
                .state()
                .bulk_inbox
                .push_back(stream_around(endpoint, &received_beacon()));
        }
        let mut count = 0;
        radio.poll(|_| count += 1).expect("poll");
        assert_eq!(count, 0);
    }

    #[test]
    fn wmi_beacon_miss_and_fatal_events_set_their_poll_flags() {
        let device = ready_device();
        let mut radio = opened(&device);
        let event = |id: u16| {
            let mut frame = vec![2, 0, 0, 4, 0, 0, 0, 0];
            frame.extend_from_slice(&id.to_be_bytes());
            frame.extend_from_slice(&[0, 0]);
            frame
        };
        device.state().events.push_back(event(0x1005));
        let poll = radio.poll(|_| {}).expect("poll");
        assert!(poll.beacon_missed && !poll.fatal);
        device.state().events.push_back(event(0x1003));
        device.state().events.push_back(event(0x1007));
        let poll = radio.poll(|_| {}).expect("poll");
        assert!(poll.fatal && !poll.beacon_missed);
    }

    #[test]
    fn a_transfer_with_a_bad_tag_is_dropped_and_later_transfers_still_arrive() {
        let device = ready_device();
        let mut radio = opened(&device);
        let mut bad = stream_around(9, &received_beacon());
        bad[3] = 0;
        device.state().bulk_inbox.push_back(bad);
        device
            .state()
            .bulk_inbox
            .push_back(stream_around(9, &received_beacon()));
        let mut count = 0;
        radio.poll(|_| count += 1).expect("poll");
        assert_eq!(count, 1);
    }
}
