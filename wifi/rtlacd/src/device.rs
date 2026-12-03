use crate::firmware::{self, Image};
use crate::regs::{
    LSSI_PATH_A, MACID, RCR, RCR_AB, RCR_ADF, RCR_AM, RCR_AMF, RCR_APM, RCR_APP_PHYSTATUS,
    RF_BAND_5G, RF_BAND_BITS, RF_CHANNEL_BITS, RXFLTMAP_DATA, RXFLTMAP_MANAGEMENT, SECCFG,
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
use softmac::link::{BAND_2GHZ, BAND_DUAL, Plan};
use softmac::session::Received;
use usbgrant::bus::Pipes;

const FC_TYPE_MASK: u8 = 0x0C;
const FC_TYPE_MANAGEMENT: u8 = 0x00;
const HEADER_BYTES: usize = 24;
const SEQUENCE_AT: usize = 22;
const ADDRESS_1_AT: usize = 4;
const LAST_2GHZ_CHANNEL: u8 = 14;
const EFUSE_PHYSICAL_BYTES: usize = 512;
const EFUSE_MAP_BYTES: usize = 512;
const EFUSE_ADDRESS_OFFSET: usize = 0x107;
const ACCEPT_ALL: u32 = 0xFFFF;
const REQUIRED: [Kind; 6] = [
    Kind::Enable,
    Kind::Mac,
    Kind::Baseband,
    Kind::Agc,
    Kind::Radio,
    Kind::Band2g,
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
            Self::Firmware(firmware::Error::Short | firmware::Error::Magic) => {
                b"firmware image not recognised"
            }
            Self::Firmware(firmware::Error::Version | firmware::Error::Layout) => {
                b"firmware image layout unsupported"
            }
            Self::Firmware(firmware::Error::MissingSection(_)) => {
                b"register tables lack a firmware section"
            }
            Self::Firmware(firmware::Error::Table(_)) => b"a firmware table step failed",
            Self::Firmware(firmware::Error::Bus) => b"register access failed during firmware load",
            Self::Firmware(firmware::Error::Transmit) => b"firmware packet was not accepted",
            Self::Firmware(firmware::Error::PageNotValid) => b"firmware page was not stored",
            Self::Firmware(firmware::Error::Busy) => b"firmware copy did not finish",
            Self::Firmware(firmware::Error::Checksum) => b"firmware checksum rejected",
            Self::Efuse(_) => b"efuse unreadable",
            Self::NoAddress => b"no station address in efuse",
            Self::Bus => b"register access failed",
            Self::Channel(_) => b"channel not supported",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Images<'a> {
    pub firmware: Image<'a>,
    pub tables: Tables<'a>,
}

pub struct Device<'a, B> {
    pub registers: Registers<B>,
    pub endpoints: Endpoints,
    pub address: [u8; 6],
    pub queue: Queue,
    pub plan: Plan,
    channel: u8,
    band_5ghz: Option<bool>,
    radio: Channel18,
    tables: Tables<'a>,
}

fn apply<B: Pipes>(
    registers: &mut Registers<B>,
    tables: &Tables<'_>,
    kind: Kind,
    radio: &mut Channel18,
) -> Result<(), Error> {
    let section = tables.section(kind).ok_or(Error::Missing(kind))?;
    tables::run(registers, &section, radio, LSSI_PATH_A).map_err(|error| Error::Table(kind, error))
}

impl<'a, B: Pipes> Device<'a, B> {
    pub fn open(mut bus: B, images: &Images<'a>) -> Result<Self, Error> {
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
        firmware::download(
            &mut registers,
            &images.tables,
            &images.firmware,
            endpoints.management(),
        )
        .map_err(Error::Firmware)?;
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
        let dual = images.tables.section(Kind::Band5g).is_some();
        Ok(Self {
            registers,
            endpoints,
            address,
            queue: Queue::new(),
            plan: if dual { BAND_DUAL } else { BAND_2GHZ },
            channel: 0,
            band_5ghz: None,
            radio,
            tables: images.tables,
        })
    }

    pub const fn channel(&self) -> u8 {
        self.channel
    }

    pub fn set_channel(&mut self, channel: u8) -> Result<(), Error> {
        self.plan.find(channel).ok_or(Error::Channel(channel))?;
        let band_5ghz = channel > LAST_2GHZ_CHANNEL;
        let base = self.radio.value.ok_or(Error::Channel(channel))?;
        if self.band_5ghz != Some(band_5ghz) {
            let kind = if band_5ghz {
                Kind::Band5g
            } else {
                Kind::Band2g
            };
            apply(&mut self.registers, &self.tables, kind, &mut self.radio)?;
            self.band_5ghz = Some(band_5ghz);
        }
        let base = self.radio.value.unwrap_or(base);
        let value = base & !(RF_CHANNEL_BITS | RF_BAND_BITS)
            | u32::from(channel)
            | if band_5ghz { RF_BAND_5G } else { 0 };
        self.registers
            .put(LSSI_PATH_A, 4, radio_word(RF_CHANNEL, value))
            .map_err(|_| Error::Bus)?;
        self.radio.value = Some(value);
        self.channel = channel;
        Ok(())
    }

    pub fn stop(&mut self) {
        let _ = apply(
            &mut self.registers,
            &self.tables,
            Kind::Disable,
            &mut self.radio,
        );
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

impl<B: Pipes> Air for Device<'_, B> {
    fn tune(&mut self, channel: u8) -> bool {
        self.set_channel(channel).is_ok()
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        self.send(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::{Device, Error, Images, receive};
    use crate::fake::{Chip, Event};
    use crate::firmware::Image;
    use crate::rig::{container, rx_packet, standard_image, tables, write};
    use rtlusb::tables::{Kind, Tables};
    use softmac::air::Air;
    use softmac::cipher::Cipher;
    use softmac::link::{BAND_2GHZ, BAND_DUAL};
    use softmac::session::{Session, Sink};
    use wifiport::message::{FrameKind, MAX_BYTES, Message, Scan};

    const ADDRESS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

    fn chip() -> Chip {
        let mut chip = Chip::new();
        let mut physical = vec![0x0F, 0x40 | 0x07, 0xEE, ADDRESS[0]];
        physical.extend([0x2F, 0x40 | 0x08]);
        physical.extend([
            ADDRESS[1], ADDRESS[2], ADDRESS[3], ADDRESS[4], ADDRESS[5], 0xEE, 0xFF,
        ]);
        chip.efuse.fill(0xFF);
        chip.efuse[..physical.len()].copy_from_slice(&physical);
        chip
    }

    fn open<'a>(
        chip: &'a mut Chip,
        image: &'a [u8],
        table: &'a [u8],
    ) -> Result<Device<'a, &'a mut Chip>, Error> {
        let images = Images {
            firmware: Image::parse(image).unwrap(),
            tables: Tables::parse(table).unwrap(),
        };
        Device::open(chip, &images)
    }

    fn first(chip: &Chip, predicate: impl Fn(&Event) -> bool) -> usize {
        chip.events.iter().position(predicate).unwrap()
    }

    fn writes_to(chip: &Chip, address: u16) -> Vec<Vec<u8>> {
        chip.writes()
            .into_iter()
            .filter(|(seen, _)| *seen == address)
            .map(|(_, bytes)| bytes)
            .collect()
    }

    #[test]
    fn bring_up_follows_the_readme_order_from_power_through_firmware_to_radio() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        open(&mut chip, &image, &table).unwrap();
        let at = |address: u16| {
            first(
                &chip,
                |event| matches!(event, Event::Write { address: seen, .. } if *seen == address),
            )
        };
        let order = [
            at(0x0005),
            at(0x0080),
            first(&chip, |event| matches!(event, Event::Bulk { .. })),
            at(0x0081),
            at(0x00CF),
            at(0x0420),
            at(0x0800),
            at(0x0C00),
            at(0x0C90),
            at(0x0610),
            at(0x0608),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    }

    #[test]
    fn the_station_address_is_read_from_efuse_and_hardware_crypto_is_disabled() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let device = open(&mut chip, &image, &table).unwrap();
        assert_eq!(device.address, ADDRESS);
        assert!(chip.writes().contains(&(0x0610, ADDRESS.to_vec())));
        assert!(chip.writes().contains(&(0x0680, vec![0])));
    }

    #[test]
    fn a_blank_efuse_or_tables_without_2ghz_stop_bring_up_before_any_write() {
        let (image, table) = (standard_image(), tables(true));
        let mut blank = Chip::new();
        assert!(matches!(
            open(&mut blank, &image, &table),
            Err(Error::NoAddress)
        ));
        let without = container(&[(Kind::Enable, vec![write(5, 1, 1)])]);
        let mut chip = chip();
        assert!(matches!(
            open(&mut chip, &image, &without),
            Err(Error::Missing(Kind::Mac))
        ));
        assert!(chip.events.is_empty());
    }

    #[test]
    fn channels_5ghz_are_planned_only_when_the_tables_carry_a_5ghz_band() {
        let image = standard_image();
        let (dual, single) = (tables(true), tables(false));
        let mut a = chip();
        assert_eq!(open(&mut a, &image, &dual).unwrap().plan, BAND_DUAL);
        let mut b = chip();
        let mut device = open(&mut b, &image, &single).unwrap();
        assert_eq!(device.plan, BAND_2GHZ);
        assert!(!device.tune(36));
    }

    #[test]
    fn the_5ghz_band_section_is_applied_once_across_consecutive_5ghz_channels() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        assert!(device.tune(6));
        assert!(device.tune(36));
        assert!(device.tune(40));
        assert_eq!(device.channel(), 40);
        assert_eq!(
            writes_to(&chip, 0x0808),
            [vec![2, 0, 0, 0], vec![5, 0, 0, 0]]
        );
    }

    #[test]
    fn returning_to_2ghz_reapplies_the_2ghz_band_section() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        assert!(device.tune(6));
        assert!(device.tune(149));
        assert!(device.tune(11));
        assert_eq!(
            writes_to(&chip, 0x0808),
            [vec![2, 0, 0, 0], vec![5, 0, 0, 0], vec![2, 0, 0, 0]]
        );
    }

    #[test]
    fn channels_outside_the_plan_are_refused_and_keep_the_current_one() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        assert!(device.tune(1));
        for channel in [0, 14, 35, 166] {
            assert!(!device.tune(channel));
        }
        assert_eq!(device.channel(), 1);
    }

    #[test]
    fn management_frames_use_the_band_basic_rate_and_data_uses_24_mbit() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        let mut management = vec![0u8; 40];
        management[0] = 0x40;
        let mut data = vec![0u8; 100];
        data[0] = 0x08;
        let rate_of = |device: &mut Device<'_, &mut Chip>| {
            let (_, bytes) = device.queue.start().unwrap();
            let rate = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) & 0x7F;
            device.queue.finish();
            rate
        };
        assert!(device.tune(6));
        assert!(device.transmit(&management));
        assert!(device.transmit(&data));
        assert_eq!(rate_of(&mut device), 0x00);
        assert_eq!(rate_of(&mut device), 0x08);
        assert!(device.tune(36));
        assert!(device.transmit(&management));
        assert_eq!(rate_of(&mut device), 0x04);
    }

    #[test]
    fn received_packets_are_tagged_with_the_current_channel() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        assert!(device.tune(44));
        let buffer = rx_packet(&[1; 30], &[], 0x04, 0);
        let received: Vec<_> = receive(device.channel(), &buffer).collect();
        assert_eq!(received[0].channel, 44);
    }

    #[test]
    fn stop_runs_the_disable_section_last() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        device.stop();
        assert_eq!(chip.writes().pop().unwrap(), (0x0005, vec![0]));
    }

    #[derive(Default)]
    struct Capture {
        messages: Vec<Vec<u8>>,
    }

    impl Sink for Capture {
        fn stack(&mut self, message: &Message<'_>) {
            let mut bytes = [0u8; MAX_BYTES];
            let length = message.encode(&mut bytes);
            self.messages.push(bytes[..length].to_vec());
        }

        fn frame(&mut self, _kind: FrameKind, _channel: u8, _rssi: i8, _data: &[u8]) {}

        fn ethernet(&mut self, _frame: &[u8]) {}

        fn carrier(&mut self, _up: bool) {}
    }

    #[test]
    fn a_full_scan_probes_only_where_transmitting_is_allowed_and_ends_with_scan_done() {
        let (image, table) = (standard_image(), tables(true));
        let mut chip = chip();
        let mut device = open(&mut chip, &image, &table).unwrap();
        let mut session = Session::new(device.address, device.plan, Cipher::Software);
        let mut sink = Capture::default();
        session.command(
            &mut device,
            &mut sink,
            &Message::Scan(Scan {
                channel: 0,
                dwell_ms: 10,
            }),
            0,
        );
        let mut probes = Vec::new();
        let mut now = 0;
        while session.deadline().is_some() {
            while let Some((_, unit)) = device.queue.start() {
                let rate = u32::from_le_bytes(unit[16..20].try_into().unwrap()) & 0x7F;
                probes.push((device.channel(), rate));
                device.queue.finish();
            }
            now += 10;
            session.tick(&mut device, &mut sink, now);
        }
        while let Some((_, unit)) = device.queue.start() {
            let rate = u32::from_le_bytes(unit[16..20].try_into().unwrap()) & 0x7F;
            probes.push((device.channel(), rate));
            device.queue.finish();
        }
        assert!(
            probes[..13]
                .iter()
                .all(|(channel, rate)| *channel <= 13 && *rate == 0)
        );
        assert!(
            probes[13..]
                .iter()
                .all(|(channel, rate)| *channel > 35 && *rate == 4)
        );
        assert!(
            !probes
                .iter()
                .any(|(channel, _)| (52..=144).contains(channel))
        );
        assert_eq!(sink.messages.last().unwrap(), &[3]);
    }
}
