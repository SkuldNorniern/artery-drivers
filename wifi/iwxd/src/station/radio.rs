use super::encode::{self, Address, Channel, MacContext, ScanRequest};
use super::layout::{
    self, ADD_STA, ADD_STA_KEY, BINDING_CONTEXT, BT_CONFIG, CAPA_ULTRA_HIGH_BAND, CONTEXT_ADD,
    CONTEXT_MODIFY, CONTEXT_REMOVE, DQA_ENABLE, INIT_EXTENDED_CFG, Id, LMAC_5G, LMAC_24G,
    MAC_CONTEXT, MCAST_FILTER, MCC_SOURCE_GET_CURRENT, NVM_ACCESS_COMPLETE, NVM_GET_INFO,
    PHY_CONTEXT, PHY_CONTEXT_VERSIONS, REMOVE_STA, SCAN_ABORT, SCAN_CONFIG, SCAN_REQUEST,
    SCD_QUEUE_CONFIG, SCD_QUEUE_VERSION, SESSION_PROTECTION, SOC_CONFIGURATION, STATUS_SUCCESS,
    TX_ANT_CONFIG, TX_COMMAND, TX_NOTIF_RATE_V2_AFTER, TX_QUEUE_ID, WORLD_DOMAIN, csr,
    scan_request, tx_command,
};
use super::notify;
use super::queue::{self, TxQueue};
use super::receive::{Class, Event, Parked, classify, park};
use crate::firmware::ucode::Ucode;
use crate::pcie::boot::step;
use crate::pcie::command::{Command, Host};
use crate::pcie::device::Outcome;
use crate::pcie::dma::Arena;
use crate::pcie::nic;
use crate::pcie::rx::PACKET_MAX;
use crate::pcie::{Error, Hardware};
use alloc::vec::Vec;
use core::mem::take;
use ieee80211::header::{FLAG_PROTECTED, Header};
use softmac::link::{BAND_DUAL, Sweep};
use softmac::session::Received;
use wifiport::message::{Bind, InstallKey, Refusal, Scan};

const COMMAND_TIMEOUT_US: u32 = 1_000_000;
const INIT_TIMEOUT_US: u32 = 2_000_000;
const SCAN_LIMIT_US: u64 = 30_000_000;
const RECEIVE_BURST: usize = 32;
const DROPPED_REPORTS: u8 = 4;
const FIRST_5GHZ_CHANNEL: u8 = 36;
const LAST_24GHZ_CHANNEL: u8 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Firmware {
    pub ultra_high_band: bool,
    pub phy_context: Option<u8>,
    pub scan_request: Option<u8>,
    pub scd_queue: Option<u8>,
    pub tx_notification: Option<u8>,
}

impl Firmware {
    pub fn of(ucode: &Ucode<'_>) -> Self {
        let version = |id: Id| ucode.cmd_version(id.opcode, id.group);
        Self {
            ultra_high_band: ucode.has_capa(CAPA_ULTRA_HIGH_BAND),
            phy_context: version(PHY_CONTEXT).map(|seen| seen.0),
            scan_request: version(SCAN_REQUEST).map(|seen| seen.0),
            scd_queue: version(SCD_QUEUE_CONFIG).map(|seen| seen.0),
            tx_notification: version(Id::new(layout::LONG, TX_COMMAND.opcode)).map(|seen| seen.1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Attached { bssid: Address, up: Up },
    Associated { bssid: Address, up: Up },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Up {
    mac: bool,
    binding: bool,
    station: bool,
    queue: bool,
}

pub(super) fn hardware_address(low: u32, high: u32) -> Address {
    let low = low.to_le_bytes();
    let high = high.to_le_bytes();
    [low[3], low[2], low[1], low[0], high[1], high[0]]
}

fn valid_address(address: &Address) -> bool {
    *address != [0; 6]
        && *address != [0xff; 6]
        && *address != [0x02, 0xcc, 0xaa, 0xff, 0xee, 0x00]
        && address[0] & 1 == 0
}

pub struct Radio {
    host: Host,
    queue: TxQueue,
    firmware: Firmware,
    scan: &'static scan_request::Layout,
    address: Address,
    rx_chains: u32,
    band_5g: bool,
    channel: Option<Channel>,
    link: Link,
    scanning: Option<u64>,
    transmit_reported: bool,
    receive_reported: bool,
    dropped: u8,
    parked: Vec<Parked>,
    buffer: [u8; PACKET_MAX],
}

impl Radio {
    pub fn start(
        hw: &mut impl Hardware,
        host: Host,
        arena: &mut Arena,
        firmware: Firmware,
    ) -> Result<Self, Error> {
        let built = TxQueue::build(hw, arena);
        let queue = step(hw, b"txq-memory", built)?;
        let scan = Self::check_versions(&firmware, hw)?;
        let mut radio = Self {
            host,
            queue,
            firmware,
            scan,
            address: [0; 6],
            rx_chains: 0,
            band_5g: true,
            channel: None,
            link: Link::Down,
            scanning: None,
            transmit_reported: false,
            receive_reported: false,
            dropped: 0,
            parked: Vec::new(),
            buffer: [0; PACKET_MAX],
        };
        radio.initialise(hw)?;
        Ok(radio)
    }

    pub const fn address(&self) -> Address {
        self.address
    }

    pub fn deadline_us(&self) -> Option<u64> {
        self.scanning.map(|started| started + SCAN_LIMIT_US)
    }

    pub fn acknowledge(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        self.host.acknowledge(hw)
    }

    fn check_versions(
        firmware: &Firmware,
        hw: &mut impl Hardware,
    ) -> Result<&'static scan_request::Layout, Error> {
        let scan_versions = scan_request::LAYOUTS.map(|layout| layout.version);
        let rows: [(&'static [u8], Option<u8>, &[u8]); 3] = [
            (
                b"version-phy-context",
                firmware.phy_context,
                &PHY_CONTEXT_VERSIONS,
            ),
            (
                b"version-scan-request",
                firmware.scan_request,
                &scan_versions,
            ),
            (
                b"version-scd-queue",
                firmware.scd_queue,
                &[SCD_QUEUE_VERSION],
            ),
        ];
        for (name, seen, wanted) in rows {
            match seen {
                Some(version) if wanted.contains(&version) => {
                    hw.report_detail(name, b"ok", u32::from(version));
                }
                Some(version) => {
                    step::<()>(hw, name, Err(Error::Version(version)))?;
                }
                None => hw.report(name, b"absent"),
            }
        }
        match firmware.scan_request {
            Some(version) => scan_request::LAYOUTS
                .iter()
                .find(|layout| layout.version == version)
                .ok_or(Error::Version(version)),
            None => Ok(&scan_request::LAYOUTS[scan_request::LAYOUTS.len() - 1]),
        }
    }

    fn command(&mut self, hw: &mut impl Hardware, id: Id, payload: &[u8]) -> Result<usize, Error> {
        let Self {
            host,
            queue,
            parked,
            buffer,
            ..
        } = self;
        let packet = host.call(
            hw,
            &Command {
                group: id.group,
                opcode: id.opcode,
                version: 0,
                payload,
            },
            COMMAND_TIMEOUT_US,
            buffer,
            |incoming, bytes| park(queue, parked, incoming, bytes),
        )?;
        if packet.failed {
            return Err(Error::Rejected(0));
        }
        Ok(packet.bytes)
    }

    fn status(&mut self, hw: &mut impl Hardware, id: Id, payload: &[u8]) -> Result<u32, Error> {
        let bytes = self.command(hw, id, payload)?;
        notify::status(&self.buffer[..bytes]).map_err(Error::from)
    }

    fn accepted(&mut self, hw: &mut impl Hardware, id: Id, payload: &[u8]) -> Result<(), Error> {
        match self.status(hw, id, payload)? {
            STATUS_SUCCESS => Ok(()),
            other => Err(Error::Rejected(other)),
        }
    }

    fn zero_status(&mut self, hw: &mut impl Hardware, id: Id, payload: &[u8]) -> Result<(), Error> {
        match self.status(hw, id, payload)? {
            0 => Ok(()),
            other => Err(Error::Rejected(other)),
        }
    }

    fn wait_init_complete(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        let deadline = hw.now_us().ok_or(Error::Clock)? + u64::from(INIT_TIMEOUT_US);
        loop {
            if let Some(at) = self
                .parked
                .iter()
                .position(|entry| matches!(entry, Parked::InitComplete))
            {
                self.parked.remove(at);
                return Ok(());
            }
            let Self {
                host,
                queue,
                parked,
                buffer,
                ..
            } = self;
            match host.poll(hw, buffer)? {
                Some(incoming) => {
                    let bytes = &buffer[..incoming.packet.bytes];
                    park(queue, parked, &incoming, bytes);
                }
                None => host.idle(hw, deadline)?,
            }
        }
    }

    fn read_address(&mut self, hw: &mut impl Hardware) -> Result<Address, Error> {
        let strap = hardware_address(
            nic::locked_read(hw, csr::MAC_ADDRESS_BASE + csr::STRAP_LOW)?,
            nic::locked_read(hw, csr::MAC_ADDRESS_BASE + csr::STRAP_HIGH)?,
        );
        if valid_address(&strap) {
            return Ok(strap);
        }
        let otp = hardware_address(
            nic::locked_read(hw, csr::MAC_ADDRESS_BASE + csr::OTP_LOW)?,
            nic::locked_read(hw, csr::MAC_ADDRESS_BASE + csr::OTP_HIGH)?,
        );
        if valid_address(&otp) {
            Ok(otp)
        } else {
            Err(Error::NoAddress)
        }
    }

    fn initialise(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        let configured = self
            .command(hw, INIT_EXTENDED_CFG, &encode::init_extended_cfg())
            .and_then(|_| self.command(hw, NVM_ACCESS_COMPLETE, &encode::zero_word()))
            .and_then(|_| self.wait_init_complete(hw));
        step(hw, b"init", configured)?;
        let nvm = self.command(hw, NVM_GET_INFO, &encode::zero_word());
        let info =
            nvm.and_then(|bytes| notify::nvm_info(&self.buffer[..bytes]).map_err(Error::from));
        let info = step(hw, b"nvm", info)?;
        let address = self.read_address(hw);
        self.address = step(hw, b"hardware-address", address)?;
        self.rx_chains = info.rx_chains;
        self.band_5g = info.band_5g;
        let sent = self
            .command(hw, TX_ANT_CONFIG, &encode::tx_antennas(info.tx_chains))
            .map(|_| ());
        step(hw, b"tx-antennas", sent)?;
        let sent = self
            .command(hw, BT_CONFIG, &encode::bt_config())
            .map(|_| ());
        step(hw, b"bt-config", sent)?;
        let sent = self
            .command(hw, SOC_CONFIGURATION, &encode::soc_configuration())
            .map(|_| ());
        step(hw, b"soc-config", sent)?;
        let sent = self
            .command(hw, DQA_ENABLE, &encode::dqa_enable(0))
            .map(|_| ());
        step(hw, b"dqa", sent)?;
        let regulatory = self.regulatory(hw);
        step(hw, b"regulatory", regulatory)?;
        let sent = self
            .command(
                hw,
                SCAN_CONFIG,
                &encode::scan_config(info.tx_chains, info.rx_chains),
            )
            .map(|_| ());
        step(hw, b"scan-config", sent)?;
        Ok(())
    }

    fn regulatory(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        let request = encode::mcc_update(WORLD_DOMAIN, MCC_SOURCE_GET_CURRENT);
        let bytes = self.command(hw, layout::MCC_UPDATE, &request)?;
        let answer = notify::mcc_response(&self.buffer[..bytes]).map_err(Error::from)?;
        hw.report_detail(b"regulatory-channels", b"ok", answer.channels);
        Ok(())
    }

    pub fn poll(
        &mut self,
        hw: &mut impl Hardware,
        deliver: &mut impl FnMut(Event<'_>),
    ) -> Result<(), Error> {
        let parked = take(&mut self.parked);
        for entry in parked {
            match entry {
                Parked::Frame {
                    data,
                    channel,
                    rssi,
                    decrypted,
                } => {
                    self.report_receive(hw);
                    deliver(Event::Frame(Received {
                        data: &data,
                        channel,
                        rssi,
                        fcs_error: false,
                        decrypted,
                    }));
                }
                Parked::ScanDone(completed) => self.finish_scan(hw, completed, deliver),
                Parked::BeaconLoss => self.lose_link(hw, deliver),
                Parked::InitComplete => {}
            }
        }
        for _ in 0..RECEIVE_BURST {
            let incoming = match self.host.poll(hw, &mut self.buffer) {
                Ok(Some(incoming)) => incoming,
                Ok(None) => break,
                Err(error @ (Error::Mismatch(_) | Error::Rx(_))) => {
                    if self.dropped < DROPPED_REPORTS {
                        self.dropped += 1;
                        step::<()>(hw, b"rx", Err(error)).ok();
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            let bytes = &mut self.buffer[..incoming.packet.bytes];
            match classify(&mut self.queue, &incoming, bytes) {
                Some(Class::Frame(mpdu)) => {
                    self.report_receive(hw);
                    deliver(Event::Frame(Received {
                        data: &self.buffer[mpdu.start..mpdu.end],
                        channel: mpdu.channel,
                        rssi: mpdu.rssi,
                        fcs_error: false,
                        decrypted: mpdu.decrypted,
                    }));
                }
                Some(Class::ScanDone(completed)) => self.finish_scan(hw, completed, deliver),
                Some(Class::BeaconLoss) => self.lose_link(hw, deliver),
                Some(Class::InitComplete) | None => {}
            }
        }
        if let (Some(started), Some(now)) = (self.scanning, hw.now_us())
            && now.saturating_sub(started) >= SCAN_LIMIT_US
        {
            let _ = self.command(hw, SCAN_ABORT, &encode::zero_word());
            self.scanning = None;
            hw.report_timed(b"scan", Outcome::Timeout, (SCAN_LIMIT_US / 1000) as u32);
            deliver(Event::ScanDone { completed: false });
        }
        Ok(())
    }

    fn report_receive(&mut self, hw: &mut impl Hardware) {
        if !self.receive_reported {
            self.receive_reported = true;
            hw.report(b"rx", b"ok");
        }
    }

    fn finish_scan(
        &mut self,
        hw: &mut impl Hardware,
        completed: bool,
        deliver: &mut impl FnMut(Event<'_>),
    ) {
        let Some(started) = self.scanning.take() else {
            return;
        };
        let elapsed = hw.now_us().unwrap_or(started).saturating_sub(started) / 1000;
        let outcome = if completed {
            Outcome::Ok
        } else {
            Outcome::Error
        };
        hw.report_timed(b"scan", outcome, u32::try_from(elapsed).unwrap_or(u32::MAX));
        deliver(Event::ScanDone { completed });
    }

    fn lose_link(&mut self, hw: &mut impl Hardware, deliver: &mut impl FnMut(Event<'_>)) {
        if self.link != Link::Down {
            hw.report(b"link", b"beacon-loss");
            deliver(Event::BeaconLoss);
        }
    }

    pub fn start_scan(&mut self, hw: &mut impl Hardware, scan: &Scan) -> Result<(), Refusal> {
        if self.scanning.is_some() {
            return Err(Refusal::Busy);
        }
        let sweep = Sweep::new(scan, BAND_DUAL)?;
        let mut channels = [Channel {
            number: 0,
            band_24g: false,
        }; scan_request::CHANNELS_MAX];
        let mut count = 0;
        for (number, _, _) in sweep {
            if (number >= FIRST_5GHZ_CHANNEL && !self.band_5g) || count == self.scan.channels_max {
                continue;
            }
            channels[count] = Channel {
                number,
                band_24g: number <= LAST_24GHZ_CHANNEL,
            };
            count += 1;
        }
        if count == 0 {
            return Err(Refusal::NoChannel);
        }
        let request = encode::scan_request(
            self.scan,
            &ScanRequest {
                address: self.address,
                channels: &channels[..count],
            },
        );
        let sent = self
            .command(hw, SCAN_REQUEST, request.as_slice())
            .map(|_| ());
        if step(hw, b"scan-request", sent).is_err() {
            return Err(Refusal::Busy);
        }
        self.scanning = Some(hw.now_us().unwrap_or(0));
        Ok(())
    }

    pub fn tune(&mut self, hw: &mut impl Hardware, number: u8) -> Result<(), Error> {
        let channel = Channel {
            number,
            band_24g: number <= LAST_24GHZ_CHANNEL,
        };
        let action = if self.channel.is_some() {
            CONTEXT_MODIFY
        } else {
            CONTEXT_ADD
        };
        let phy = encode::phy_context(
            action,
            channel,
            self.rx_chains,
            self.firmware.ultra_high_band,
        );
        let sent = self.command(hw, PHY_CONTEXT, phy.as_slice()).map(|_| ());
        step(hw, b"phy", sent)?;
        self.channel = Some(channel);
        Ok(())
    }

    pub fn bind(&mut self, hw: &mut impl Hardware, bind: &Bind) -> Result<(), Error> {
        if bind.aid == 0 {
            self.attach(hw, bind.bssid)
        } else {
            self.associate(hw, bind)
        }
    }

    fn attach(&mut self, hw: &mut impl Hardware, bssid: Address) -> Result<(), Error> {
        if self.link != Link::Down {
            return step(hw, b"mac", Err(Error::Busy));
        }
        let Some(channel) = self.channel else {
            return step(hw, b"mac", Err(Error::NotTuned));
        };
        let mut up = Up::default();
        let built = self.build_link(hw, bssid, channel, &mut up);
        self.link = Link::Attached { bssid, up };
        self.transmit_reported = false;
        self.receive_reported = false;
        if built.is_err() {
            self.unbind(hw);
        }
        built
    }

    fn build_link(
        &mut self,
        hw: &mut impl Hardware,
        bssid: Address,
        channel: Channel,
        up: &mut Up,
    ) -> Result<(), Error> {
        let mac = encode::mac_context(&MacContext {
            action: CONTEXT_ADD,
            address: self.address,
            bssid,
            aid: None,
        });
        let sent = self.command(hw, MAC_CONTEXT, &mac).map(|_| ());
        step(hw, b"mac", sent)?;
        up.mac = true;
        let lmac = if channel.band_24g { LMAC_24G } else { LMAC_5G };
        let sent = self.zero_status(hw, BINDING_CONTEXT, &encode::binding(CONTEXT_ADD, lmac));
        step(hw, b"binding", sent)?;
        up.binding = true;
        let sta = encode::add_sta(false, bssid, 0, 0);
        let sent = self.accepted(hw, ADD_STA, &sta);
        step(hw, b"sta", sent)?;
        up.station = true;
        let enabled = self.enable_queue(hw);
        step(hw, b"txq", enabled)?;
        up.queue = true;
        let protect = encode::session_protection(CONTEXT_ADD);
        let sent = self.command(hw, SESSION_PROTECTION, &protect).map(|_| ());
        let _ = step(hw, b"protect", sent);
        Ok(())
    }

    fn enable_queue(&mut self, hw: &mut impl Hardware) -> Result<(), Error> {
        self.queue.reset();
        let request = encode::scd_queue_add(
            self.queue.byte_counts_address(),
            self.queue.descriptors_address(),
            queue::SIZE_CODE,
            layout::MGMT_TID,
        );
        let bytes = self.command(hw, SCD_QUEUE_CONFIG, &request)?;
        let grant = notify::queue_grant(&self.buffer[..bytes]).map_err(Error::from)?;
        if grant.queue != TX_QUEUE_ID || grant.write_pointer != 0 {
            return Err(Error::Rejected(u32::from(grant.queue)));
        }
        Ok(())
    }

    fn associate(&mut self, hw: &mut impl Hardware, bind: &Bind) -> Result<(), Error> {
        let Link::Attached { bssid, up } = self.link else {
            return step(hw, b"assoc", Err(Error::NotBound));
        };
        if bssid != bind.bssid {
            return step(hw, b"assoc", Err(Error::NotBound));
        }
        let mac = encode::mac_context(&MacContext {
            action: CONTEXT_MODIFY,
            address: self.address,
            bssid,
            aid: Some(bind.aid),
        });
        let sent = self.command(hw, MAC_CONTEXT, &mac).map(|_| ());
        let modified = sent.and_then(|()| {
            let sta = encode::add_sta(true, bssid, bind.aid, 1 << TX_QUEUE_ID);
            self.accepted(hw, ADD_STA, &sta)
        });
        step(hw, b"assoc", modified)?;
        let allowed = self
            .command(hw, MCAST_FILTER, &encode::mcast_filter(bssid))
            .map(|_| ());
        let _ = step(hw, b"multicast", allowed);
        self.link = Link::Associated { bssid, up };
        Ok(())
    }

    pub fn unbind(&mut self, hw: &mut impl Hardware) {
        let up = match self.link {
            Link::Down => return,
            Link::Attached { up, .. } | Link::Associated { up, .. } => up,
        };
        self.link = Link::Down;
        let mut first = Ok(());
        if up.queue {
            let mut request = encode::scd_queue_add(0, 0, 0, layout::MGMT_TID);
            request[layout::scd_queue::OPERATION] = 1;
            first = first.and(self.command(hw, SCD_QUEUE_CONFIG, &request).map(|_| ()));
        }
        if up.station {
            first = first.and(
                self.command(hw, REMOVE_STA, &encode::remove_sta())
                    .map(|_| ()),
            );
        }
        if up.binding {
            let request = encode::binding(CONTEXT_REMOVE, LMAC_24G);
            first = first.and(self.command(hw, BINDING_CONTEXT, &request).map(|_| ()));
        }
        if up.mac {
            first = first.and(
                self.command(hw, MAC_CONTEXT, &encode::mac_context_remove())
                    .map(|_| ()),
            );
        }
        let _ = step(hw, b"unbind", first);
    }

    pub fn install_key(&mut self, hw: &mut impl Hardware, key: &InstallKey) -> Result<(), Error> {
        if self.link == Link::Down {
            return step(hw, b"keys", Err(Error::NotBound));
        }
        let Some(request) = encode::add_sta_key(key) else {
            return Ok(());
        };
        let sent = self.accepted(hw, ADD_STA_KEY, &request);
        step(hw, b"keys", sent)
    }

    pub fn transmit(&mut self, hw: &mut impl Hardware, frame: &[u8]) -> Result<(), Error> {
        if self.link == Link::Down {
            return Err(Error::NotBound);
        }
        let (header, body) = Header::parse(frame).map_err(|_| Error::Shape(frame.len()))?;
        let header_bytes = frame.len() - body.len();
        let rate = match self.firmware.tx_notification {
            Some(version) if version > TX_NOTIF_RATE_V2_AFTER => {
                tx_command::RATE_ANTENNA_A | tx_command::RATE_OFDM_V2 | tx_command::OFDM_6_MBPS_V2
            }
            _ => tx_command::RATE_ANTENNA_A | tx_command::OFDM_6_MBPS_V1,
        };
        let sent = self.queue.submit(
            hw,
            &frame[..header_bytes],
            body,
            header.flags & FLAG_PROTECTED != 0,
            rate,
        );
        if sent.is_ok() == self.transmit_reported {
            return sent;
        }
        self.transmit_reported = sent.is_ok();
        step(hw, b"tx", sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Frame, Options};
    use crate::firmware::ucode::Ucode;
    use crate::pcie::boot::start;
    use crate::pcie::device::Device;
    use crate::pcie::dma::Arena;
    use crate::station::layout::{CONTEXT_ADD, CONTEXT_MODIFY, missed_beacons, scan_request};
    use crate::station::queue;
    use crate::station::receive::Event;
    use crate::synthetic::{self, BSSID, GOOD, SELF, data_frame, nvm_response, packet};
    use core::array::from_fn;
    use wifiport::message::{InstallKey, KeyKind};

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

    fn key(kind: KeyKind, index: u8) -> InstallKey {
        InstallKey {
            kind,
            index,
            address: BSSID,
            key: from_fn(|at| 0x40 + at as u8),
        }
    }

    fn join(bench: &mut Bench) {
        bench.radio.tune(&mut bench.fake, 6).unwrap();
        bench.radio.bind(&mut bench.fake, &bind(0)).unwrap();
        bench.radio.bind(&mut bench.fake, &bind(7)).unwrap();
    }

    fn reported(bench: &Bench, step: &[u8], outcome: &[u8]) -> bool {
        bench.fake.reports.contains(&(step, outcome))
    }

    #[test]
    fn station_bring_up_reads_its_address_and_reports_each_step() {
        let bench = bench();
        assert_eq!(bench.radio.address(), SELF);
        for name in [
            &b"init"[..],
            b"nvm",
            b"hardware-address",
            b"tx-antennas",
            b"regulatory",
            b"scan-config",
        ] {
            assert!(
                bench.fake.reports.iter().any(|(step, _)| *step == name),
                "{}",
                String::from_utf8_lossy(name)
            );
        }
        assert!(
            bench.fake.violations.is_empty(),
            "{:?}",
            bench.fake.violations
        );
    }

    #[test]
    fn scan_command_of_another_version_stops_bring_up_and_names_the_version() {
        let (fake, radio) = start_radio(Firmware {
            scan_request: Some(14),
            ..FIRMWARE
        });
        assert_eq!(radio.err(), Some(Error::Version(14)));
        assert!(fake.details.contains(&(&b"version-scan-request"[..], 14)));
        assert!(fake.received.is_empty());
    }

    #[test]
    fn scan_command_of_version_15_comes_up_and_sends_entries_without_flags() {
        let (mut fake, radio) = start_radio(Firmware {
            scan_request: Some(15),
            ..FIRMWARE
        });
        let mut radio = radio.unwrap();
        assert!(fake.details.contains(&(&b"version-scan-request"[..], 15)));
        let before = fake.received.len();
        radio
            .start_scan(
                &mut fake,
                &Scan {
                    channel: 0,
                    dwell_ms: 50,
                },
            )
            .unwrap();
        let payload = &fake.received[before].payload[..];
        assert_eq!(payload.len(), scan_request::BYTES);
        let count = usize::from(payload[scan_request::CHANNELS_COUNT]);
        assert!(count > 0);
        for slot in 0..count {
            let at = scan_request::CHANNELS_FIRST + slot * scan_request::CHANNEL_BYTES;
            assert_eq!(payload[at..at + 4], [0; 4]);
            assert!(payload[at + 5] <= 1);
        }
    }

    #[test]
    fn card_without_a_valid_address_stops_bring_up() {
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
    fn scan_is_one_firmware_request_and_ends_in_one_done_event() {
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
        assert!(reported(&bench, b"scan", b"ok"));
    }

    #[test]
    fn scan_of_a_channel_outside_the_plan_is_refused_before_any_command() {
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
    fn failed_scan_completion_reports_not_completed() {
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
        assert!(reported(&bench, b"scan", b"error"));
    }

    #[test]
    fn join_reports_every_stage_from_phy_to_association() {
        let mut bench = bench();
        join(&mut bench);
        for name in [&b"phy"[..], b"mac", b"binding", b"sta", b"txq", b"assoc"] {
            assert!(
                bench.fake.reports.iter().any(|(step, _)| *step == name),
                "{}",
                String::from_utf8_lossy(name)
            );
        }
        assert!(
            bench.fake.violations.is_empty(),
            "{:?}",
            bench.fake.violations
        );
    }

    #[test]
    fn bind_before_any_channel_is_refused_as_not_tuned() {
        let mut bench = bench();
        assert_eq!(
            bench.radio.bind(&mut bench.fake, &bind(0)),
            Err(Error::NotTuned)
        );
    }

    #[test]
    fn second_channel_modifies_the_phy_context_instead_of_adding_it() {
        let mut bench = bench();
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
    fn integrity_key_is_not_sent_while_pairwise_and_group_keys_are() {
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
        assert_eq!(bench.fake.received.len() - before, 2);
    }

    #[test]
    fn key_without_a_bound_station_is_refused() {
        let mut bench = bench();
        assert_eq!(
            bench
                .radio
                .install_key(&mut bench.fake, &key(KeyKind::Pairwise, 0)),
            Err(Error::NotBound)
        );
    }

    #[test]
    fn transmitted_frame_reaches_the_queue_with_its_mac_header_and_payload_intact() {
        let mut bench = bench();
        join(&mut bench);
        let frame = auth_frame();
        bench.radio.transmit(&mut bench.fake, &frame).unwrap();
        let sent = &bench.fake.transmitted[0];
        assert_eq!(sent.bytes[32..56], frame[..24]);
        assert_eq!(sent.bytes[56..], frame[24..]);
        let length = u16::from_le_bytes([sent.bytes[4], sent.bytes[5]]);
        assert_eq!(usize::from(length), frame.len());
        assert_eq!(usize::from(sent.byte_count), frame.len());
        assert!(reported(&bench, b"tx", b"ok"));
        assert!(
            bench.fake.violations.is_empty(),
            "{:?}",
            bench.fake.violations
        );
    }

    #[test]
    fn frame_before_any_binding_is_refused_and_a_full_queue_frees_on_the_firmware_response() {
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
        assert_eq!(accepted, queue::ENTRIES - 1);
        run(&mut bench, |_| {});
        run(&mut bench, |_| {});
        assert!(bench.radio.transmit(&mut bench.fake, &auth_frame()).is_ok());
    }

    #[test]
    fn frame_the_firmware_delivers_reaches_the_station_with_its_channel_and_signal() {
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
        assert!(reported(&bench, b"rx", b"ok"));
    }

    #[test]
    fn missed_beacons_below_the_threshold_are_ignored_and_at_it_the_bound_link_is_lost() {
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
        bench
            .fake
            .push_notification(notify(missed_beacons::THRESHOLD - 1));
        run(&mut bench, |event| {
            lost += usize::from(event == Event::BeaconLoss)
        });
        assert_eq!(lost, 0);
        bench
            .fake
            .push_notification(notify(missed_beacons::THRESHOLD));
        run(&mut bench, |event| {
            lost += usize::from(event == Event::BeaconLoss)
        });
        assert_eq!(lost, 1);
        assert!(reported(&bench, b"link", b"beacon-loss"));
    }

    #[test]
    fn unbinding_lets_the_station_join_again() {
        let mut bench = bench();
        join(&mut bench);
        bench.radio.unbind(&mut bench.fake);
        bench.radio.bind(&mut bench.fake, &bind(0)).unwrap();
        assert!(bench.radio.transmit(&mut bench.fake, &auth_frame()).is_ok());
    }

    #[test]
    fn bind_for_an_aid_that_was_never_attached_is_refused_as_not_bound() {
        let mut bench = bench();
        bench.radio.tune(&mut bench.fake, 6).unwrap();
        assert_eq!(
            bench.radio.bind(&mut bench.fake, &bind(7)),
            Err(Error::NotBound)
        );
    }

    #[test]
    fn reply_matching_no_command_is_reported_and_the_receive_path_continues() {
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
        assert!(reported(&bench, b"rx", b"response matches no command"));
    }
}
