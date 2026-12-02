use super::encode::{self, Address, Channel, MacContext, ScanRequest};
use super::layout::{
    self, ADD_STA, ADD_STA_KEY, BINDING_CONTEXT, BT_CONFIG, CAPA_ULTRA_HIGH_BAND, CONTEXT_ADD,
    CONTEXT_MODIFY, CONTEXT_REMOVE, DQA_ENABLE, INIT_EXTENDED_CFG, Id, LMAC_5G, LMAC_24G,
    MAC_CONTEXT, MCAST_FILTER, MCC_SOURCE_GET_CURRENT, NVM_ACCESS_COMPLETE, NVM_GET_INFO,
    PHY_CONTEXT, PHY_CONTEXT_VERSIONS, REMOVE_STA, SCAN_ABORT, SCAN_CONFIG, SCAN_REQUEST,
    SCAN_REQUEST_VERSION, SCD_QUEUE_CONFIG, SCD_QUEUE_VERSION, SESSION_PROTECTION,
    SOC_CONFIGURATION, STATUS_SUCCESS, TX_ANT_CONFIG, TX_COMMAND, TX_NOTIF_RATE_V2_AFTER,
    TX_QUEUE_ID, WORLD_DOMAIN, csr, scan_request, tx_command,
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
        let mut radio = Self {
            host,
            queue,
            firmware,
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
        radio.check_versions(hw)?;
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

    fn check_versions(&self, hw: &mut impl Hardware) -> Result<(), Error> {
        let rows: [(&'static [u8], Option<u8>, &[u8]); 3] = [
            (
                b"version-phy-context",
                self.firmware.phy_context,
                &PHY_CONTEXT_VERSIONS,
            ),
            (
                b"version-scan-request",
                self.firmware.scan_request,
                &[SCAN_REQUEST_VERSION],
            ),
            (
                b"version-scd-queue",
                self.firmware.scd_queue,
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
        Ok(())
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
            if (number >= FIRST_5GHZ_CHANNEL && !self.band_5g) || count == channels.len() {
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
        let request = encode::scan_request(&ScanRequest {
            address: self.address,
            channels: &channels[..count],
        });
        let sent = self.command(hw, SCAN_REQUEST, &request).map(|_| ());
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
