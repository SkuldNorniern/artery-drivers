use crate::calib::Calibration;
use crate::channel::{self, Channel};
use crate::chip::{self, Chip};
use crate::eeprom::{self, Eeprom, board, power};
use crate::error::Error;
use crate::ini::{self, ChannelMode, TxGain};
use crate::mac::{self, queues};
use crate::reset;
use crate::transport::Transport;
use crate::wmi::{Command, Wmi};

const PHY_SPECTRAL_SCAN: u32 = 0x9910;
const PHY_RF_CONTROL_3: u32 = 0x9828;
const END_TO_ADC_ON: u32 = 0xFF00_0000;
const REVISION_1_0: u32 = 0;
const POWER_LIMIT_HALF_DB: u8 = 40;
const MODE_11NG: u16 = 1;
const STATION_ID_HIGH_BASE_RATE_MASK: u32 = mac::STA_BASE_RATE_11B;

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
}

impl<T: Transport> Radio<T> {
    pub fn open(mut wmi: Wmi<T>) -> Result<Self, Error> {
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
        let wmi = &mut self.wmi;
        wmi.send(Command::DisableInterrupts, &[])?;
        wmi.send(Command::DrainTransmitAll, &[])?;
        wmi.send(Command::StopReceive, &[])?;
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
        wmi.send(Command::StartReceive, &[])?;
        mac::enable_receive(wmi)?;
        mac::receive_filter(wmi)?;
        mac::start_pcu_receive(wmi)?;
        wmi.send(Command::SetMode, &MODE_11NG.to_be_bytes())?;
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
