use crate::firmware;
use crate::regs::{
    CR, CR_RUNNING, LSSI_PATH_A, MACID, RCR, RCR_AB, RCR_ADF, RCR_AM, RCR_AMF, RCR_APM,
    RCR_APP_PHYSTATUS, RF_CHANNEL_MASK, RXFLTMAP_DATA, RXFLTMAP_MANAGEMENT, SECCFG,
};
use crate::rxdesc;
use crate::txdesc::{self, Descriptor};
use rtlusb::bus::Registers;
use rtlusb::efuse;
use rtlusb::endpoints::{self, Endpoints};
use rtlusb::queue::Queue;
use rtlusb::rate;
use rtlusb::tables::{self, Channel18, Kind, RF_CHANNEL, Tables, radio_word};
use softmac::air::Air;
use softmac::session::Received;
use usbgrant::bus::Control;

const FC_TYPE_MASK: u8 = 0x0C;
const FC_TYPE_MANAGEMENT: u8 = 0x00;
const HEADER_BYTES: usize = 24;
const SEQUENCE_AT: usize = 22;
const ADDRESS_1_AT: usize = 4;
const LAST_2GHZ_CHANNEL: u8 = 14;
const EFUSE_PHYSICAL_BYTES: usize = 256;
const EFUSE_MAP_BYTES: usize = 512;
const EFUSE_ADDRESS_OFFSET: usize = 0xD7;
const ACCEPT_ALL: u32 = 0xFFFF;
const REQUIRED: [Kind; 5] = [
    Kind::Enable,
    Kind::Mac,
    Kind::Baseband,
    Kind::Agc,
    Kind::Radio,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Endpoints(endpoints::Error),
    Missing(Kind),
    Table(Kind, tables::RunError),
    Firmware(firmware::Error),
    Efuse(efuse::Error),
    NoAddress,
    Bus,
    Channel(u8),
}

impl Error {
    pub const fn reason(&self) -> &'static [u8] {
        match self {
            Self::Endpoints(endpoints::Error::Bus) => b"configuration descriptor unreadable",
            Self::Endpoints(endpoints::Error::Malformed) => b"configuration descriptor malformed",
            Self::Endpoints(endpoints::Error::NoReceive) => b"no bulk in endpoint",
            Self::Endpoints(endpoints::Error::NoTransmit) => b"no bulk out endpoint",
            Self::Missing(_) => b"register tables lack a required section",
            Self::Table(_, tables::RunError::Bus) => {
                b"register access failed while applying tables"
            }
            Self::Table(_, tables::RunError::Timeout { .. }) => b"a table poll timed out",
            Self::Firmware(firmware::Error::Short) => b"firmware image too short",
            Self::Firmware(firmware::Error::Signature) => b"firmware signature not recognised",
            Self::Firmware(firmware::Error::Bus) => b"register access failed during firmware load",
            Self::Firmware(firmware::Error::Checksum) => b"firmware checksum rejected",
            Self::Firmware(firmware::Error::NotStarted) => b"firmware did not start",
            Self::Efuse(_) => b"efuse unreadable",
            Self::NoAddress => b"no station address in efuse",
            Self::Bus => b"register access failed",
            Self::Channel(_) => b"channel not supported",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Images<'a> {
    pub firmware: firmware::Image<'a>,
    pub tables: Tables<'a>,
}

pub struct Device<B> {
    pub registers: Registers<B>,
    pub endpoints: Endpoints,
    pub address: [u8; 6],
    pub queue: Queue,
    channel: u8,
    radio: Channel18,
}

fn apply<B: Control>(
    registers: &mut Registers<B>,
    tables: &Tables<'_>,
    kind: Kind,
    radio: &mut Channel18,
) -> Result<(), Error> {
    let section = tables.section(kind).ok_or(Error::Missing(kind))?;
    tables::run(registers, &section, radio, LSSI_PATH_A).map_err(|error| Error::Table(kind, error))
}

impl<B: Control> Device<B> {
    pub fn open(mut bus: B, images: &Images<'_>) -> Result<Self, Error> {
        if let Some(kind) = REQUIRED
            .into_iter()
            .find(|kind| images.tables.section(*kind).is_none())
        {
            return Err(Error::Missing(kind));
        }
        let endpoints = endpoints::read(&mut bus).map_err(Error::Endpoints)?;
        let mut registers = Registers::new(bus);
        let mut radio = Channel18::default();
        apply(&mut registers, &images.tables, Kind::Enable, &mut radio)?;
        registers
            .put(CR, 2, u32::from(CR_RUNNING))
            .map_err(|_| Error::Bus)?;
        firmware::download(&mut registers, &images.firmware).map_err(Error::Firmware)?;
        let map: [u8; EFUSE_MAP_BYTES] =
            efuse::read_map(&mut registers, EFUSE_PHYSICAL_BYTES).map_err(Error::Efuse)?;
        let address = efuse::station_address(&map, EFUSE_ADDRESS_OFFSET).ok_or(Error::NoAddress)?;
        for kind in [Kind::Mac, Kind::Baseband, Kind::Agc, Kind::Radio] {
            apply(&mut registers, &images.tables, kind, &mut radio)?;
        }
        let bus = |_| Error::Bus;
        registers.write(MACID, &address).map_err(bus)?;
        registers.put(SECCFG, 1, 0).map_err(bus)?;
        registers
            .put(RXFLTMAP_MANAGEMENT, 2, ACCEPT_ALL)
            .map_err(bus)?;
        registers.put(RXFLTMAP_DATA, 2, ACCEPT_ALL).map_err(bus)?;
        registers
            .put(
                RCR,
                4,
                RCR_APM | RCR_AM | RCR_AB | RCR_ADF | RCR_AMF | RCR_APP_PHYSTATUS,
            )
            .map_err(bus)?;
        Ok(Self {
            registers,
            endpoints,
            address,
            queue: Queue::new(),
            channel: 0,
            radio,
        })
    }

    pub const fn channel(&self) -> u8 {
        self.channel
    }

    pub fn set_channel(&mut self, channel: u8) -> Result<(), Error> {
        if channel == 0 || channel > LAST_2GHZ_CHANNEL {
            return Err(Error::Channel(channel));
        }
        let base = self.radio.value.ok_or(Error::Channel(channel))?;
        let value = base & !RF_CHANNEL_MASK | u32::from(channel);
        self.registers
            .put(LSSI_PATH_A, 4, radio_word(RF_CHANNEL, value))
            .map_err(|_| Error::Bus)?;
        self.radio.value = Some(value);
        self.channel = channel;
        Ok(())
    }

    pub fn stop(&mut self, tables: &Tables<'_>) {
        let _ = apply(&mut self.registers, tables, Kind::Disable, &mut self.radio);
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        let Some(header) = frame.get(..HEADER_BYTES) else {
            return false;
        };
        let management = header[0] & FC_TYPE_MASK == FC_TYPE_MANAGEMENT;
        let descriptor = Descriptor {
            length: frame.len() as u16,
            broadcast: header[ADDRESS_1_AT] & 1 != 0,
            queue: if management {
                txdesc::QUEUE_MANAGEMENT
            } else {
                txdesc::QUEUE_BEST_EFFORT
            },
            rate: match (management, self.channel <= LAST_2GHZ_CHANNEL) {
                (true, true) => rate::CCK_1,
                (true, false) => rate::OFDM_6,
                (false, _) => rate::OFDM_24,
            },
            sequence: u16::from_le_bytes([header[SEQUENCE_AT], header[SEQUENCE_AT + 1]]) >> 4,
        };
        let endpoint = if management {
            self.endpoints.management()
        } else {
            self.endpoints.data()
        };
        let mut encoded = [0u8; txdesc::BYTES];
        descriptor.encode(&mut encoded);
        self.queue
            .push(&encoded, (endpoint.address, endpoint.max_packet), frame)
    }
}

pub fn receive(channel: u8, buffer: &[u8]) -> impl Iterator<Item = Received<'_>> {
    rxdesc::packets(buffer).map(move |packet| Received {
        data: packet.data,
        channel,
        rssi: packet.rssi,
        fcs_error: packet.crc_error,
        decrypted: false,
    })
}

impl<B: Control> Air for Device<B> {
    fn tune(&mut self, channel: u8) -> bool {
        self.set_channel(channel).is_ok()
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        self.send(frame)
    }
}
