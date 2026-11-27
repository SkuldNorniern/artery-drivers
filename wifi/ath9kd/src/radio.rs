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
