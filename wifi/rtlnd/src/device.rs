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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Chip;
    use crate::firmware::Image;
    use crate::rig::{container, firmware_bytes, full_tables, rx_packet, write};
    use ieee80211::header::{Header, SUBTYPE_PROBE_REQUEST, TYPE_MANAGEMENT};
    use rtlusb::tables::{Kind, Tables};
    use softmac::cipher::Cipher;
    use softmac::link::BAND_2GHZ;
    use softmac::session::{Session, Sink};
    use wifiport::message::{FrameKind, MAX_BYTES, Message, Scan};
    use wifisim::access_point::{AccessPoint, Secrets};
    use wland::supplicant::Akm;

    const ADDRESS: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];

    #[derive(Default)]
    struct Capture {
        frames: Vec<(FrameKind, u8, i8, Vec<u8>)>,
        messages: Vec<Vec<u8>>,
    }

    impl Sink for Capture {
        fn stack(&mut self, message: &Message<'_>) {
            let mut bytes = [0u8; MAX_BYTES];
            let length = message.encode(&mut bytes);
            self.messages.push(bytes[..length].to_vec());
        }

        fn frame(&mut self, kind: FrameKind, channel: u8, rssi: i8, data: &[u8]) {
            self.frames.push((kind, channel, rssi, data.to_vec()));
        }

        fn ethernet(&mut self, _frame: &[u8]) {}

        fn carrier(&mut self, _up: bool) {}
    }

    fn chip() -> Chip {
        let mut chip = Chip::new();
        let mut physical = vec![0x4F, 0x30 | 0x07, 0xEE, ADDRESS[0]];
        physical.extend([
            0x6F,
            0x30 | 0x08,
            ADDRESS[1],
            ADDRESS[2],
            ADDRESS[3],
            ADDRESS[4],
        ]);
        physical.extend([ADDRESS[5], 0xEE, 0xFF]);
        chip.efuse.fill(0xFF);
        chip.efuse[..physical.len()].copy_from_slice(&physical);
        chip.expected_firmware = firmware_bytes(5000)[firmware::HEADER_BYTES..].to_vec();
        chip
    }

    fn open(chip: &mut Chip) -> Result<Device<&mut Chip>, Error> {
        let firmware = firmware_bytes(5000);
        let tables = full_tables();
        open_with(chip, &firmware, &tables)
    }

    fn open_with<'a>(
        chip: &'a mut Chip,
        firmware: &[u8],
        tables: &[u8],
    ) -> Result<Device<&'a mut Chip>, Error> {
        let images = Images {
            firmware: Image::parse(firmware).map_err(Error::Firmware)?,
            tables: Tables::parse(tables).unwrap(),
        };
        Device::open(chip, &images)
    }

    #[test]
    fn station_address_is_read_from_the_efuse() {
        let mut chip = chip();
        let device = open(&mut chip).unwrap();
        assert_eq!(device.address, ADDRESS);
    }

    #[test]
    fn missing_required_table_section_refuses_bring_up_before_any_register_access() {
        let mut chip = chip();
        let tables = container(&[(Kind::Enable, vec![write(5, 1, 1)]), (Kind::Mac, vec![])]);
        let result = open_with(&mut chip, &firmware_bytes(5000), &tables);
        assert!(matches!(result, Err(Error::Missing(Kind::Baseband))));
        assert!(chip.events.is_empty());
    }

    #[test]
    fn blank_efuse_refuses_bring_up_with_no_station_address() {
        let mut chip = chip();
        chip.efuse.fill(0xFF);
        assert!(matches!(open(&mut chip), Err(Error::NoAddress)));
    }

    #[test]
    fn rejected_firmware_checksum_fails_bring_up_with_the_firmware_error() {
        let mut chip = chip();
        chip.expected_firmware = vec![1; 10];
        assert!(matches!(
            open(&mut chip),
            Err(Error::Firmware(firmware::Error::Checksum))
        ));
    }

    #[test]
    fn configuration_without_bulk_endpoints_refuses_bring_up_before_any_register_write() {
        let mut chip = chip();
        chip.configuration.truncate(18);
        chip.configuration[2] = 18;
        assert!(matches!(open(&mut chip), Err(Error::Endpoints(_))));
        assert!(chip.events.is_empty());
    }

    #[test]
    fn channels_outside_one_to_fourteen_are_refused_and_keep_the_current_channel() {
        let mut chip = chip();
        let mut device = open(&mut chip).unwrap();
        assert!(device.tune(1));
        assert!(!device.tune(0));
        assert!(!device.tune(15));
        assert!(!device.tune(36));
        assert_eq!(device.channel(), 1);
    }

    #[test]
    fn radio_table_without_the_channel_register_refuses_every_channel() {
        let mut chip = chip();
        let tables = container(&[
            (Kind::Enable, vec![]),
            (Kind::Mac, vec![]),
            (Kind::Baseband, vec![]),
            (Kind::Agc, vec![]),
            (Kind::Radio, vec![]),
        ]);
        let mut device = open_with(&mut chip, &firmware_bytes(5000), &tables).unwrap();
        assert!(!device.tune(6));
    }

    #[test]
    fn management_frames_use_the_first_bulk_out_endpoint_and_data_the_second() {
        let mut chip = chip();
        let mut device = open(&mut chip).unwrap();
        assert!(device.tune(6));
        let mut management = vec![0u8; 40];
        management[0] = 0x40;
        management[4] = 0xFF;
        assert!(device.transmit(&management));
        let mut data = vec![0u8; 100];
        data[0] = 0x08;
        data[4] = 0x02;
        assert!(device.transmit(&data));
        let (endpoint, _) = device.queue.start().unwrap();
        assert_eq!(endpoint, 0x02);
        device.queue.finish();
        let (endpoint, _) = device.queue.start().unwrap();
        assert_eq!(endpoint, 0x03);
    }

    #[test]
    fn frame_shorter_than_an_802_11_header_is_not_queued() {
        let mut chip = chip();
        let mut device = open(&mut chip).unwrap();
        assert!(!device.transmit(&[0x08; 10]));
        assert!(device.queue.start().is_none());
    }

    #[test]
    fn received_packets_carry_the_tuned_channel() {
        let mut chip = chip();
        let mut device = open(&mut chip).unwrap();
        assert!(device.tune(11));
        let mut buffer = rx_packet(&[1; 30], &[], 0, 0x04, 0);
        buffer.extend(rx_packet(&[2; 30], &[], 0, 0x04, 0));
        let received: Vec<_> = receive(device.channel(), &buffer).collect();
        assert_eq!(received.len(), 2);
        assert!(received.iter().all(|packet| packet.channel == 11));
    }

    #[test]
    fn scan_probes_on_the_management_endpoint_and_lists_a_received_beacon() {
        let mut chip = chip();
        let mut device = open(&mut chip).unwrap();
        let mut session = Session::new(device.address, BAND_2GHZ, Cipher::Software);
        let mut sink = Capture::default();
        session.command(
            &mut device,
            &mut sink,
            &Message::Scan(Scan {
                channel: 6,
                dwell_ms: 40,
            }),
            0,
        );
        assert_eq!(device.channel(), 6);
        let (endpoint, unit) = device.queue.start().unwrap();
        assert_eq!(endpoint, 0x02);
        let (header, _) = Header::parse(&unit[32..]).unwrap();
        assert_eq!(
            (header.kind, header.subtype),
            (TYPE_MANAGEMENT, SUBTYPE_PROBE_REQUEST)
        );
        device.queue.finish();

        let mut point = AccessPoint::new(
            [2, 0, 0, 0, 0, 1],
            b"simnet",
            6,
            b"correct horse",
            Akm::Psk,
            -42,
            Secrets {
                anonce: [1; 32],
                gtk: [2; 16],
                sae: [3; 96],
            },
        );
        let beacon = point.beacon();
        let buffer = rx_packet(&beacon, &[0x28, 0, 0, 0, 0, 0, 0, 0], 0, 0x04, 1 << 26);
        let received: Vec<_> = receive(device.channel(), &buffer).collect();
        for packet in &received {
            session.receive(&mut sink, packet);
        }
        assert_eq!(sink.frames.len(), 1);
        let (kind, channel, _, data) = &sink.frames[0];
        assert_eq!((*kind, *channel), (FrameKind::Management, 6));
        assert_eq!(data, &beacon);

        session.tick(&mut device, &mut sink, 40);
        assert_eq!(sink.messages.last().unwrap(), &[3]);
    }
}
