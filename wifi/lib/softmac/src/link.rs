use ieee80211::Address;
use ieee80211::data::{Direction, ETHERNET_HEADER, ETHERTYPE_EAPOL, from_ethernet};
use wifiport::VERSION;
use wifiport::message::{CAPABILITY_CCMP, FRAME_MAX, Hello, Message, Refusal, Scan};

const fn channel(number: u8, active: bool) -> Channel {
    Channel { number, active }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Channel {
    pub number: u8,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan(&'static [Channel]);

impl Plan {
    pub const fn new(channels: &'static [Channel]) -> Self {
        Self(channels)
    }

    pub fn between(&self, first: u8, last: u8) -> Self {
        let start = self.0.partition_point(|entry| entry.number < first);
        let end = self
            .0
            .partition_point(|entry| entry.number <= last)
            .max(start);
        Self(&self.0[start..end])
    }

    pub fn find(&self, number: u8) -> Option<Channel> {
        self.0.iter().copied().find(|entry| entry.number == number)
    }
}

pub const BAND_2GHZ: Plan = Plan::new(&[
    channel(1, true),
    channel(2, true),
    channel(3, true),
    channel(4, true),
    channel(5, true),
    channel(6, true),
    channel(7, true),
    channel(8, true),
    channel(9, true),
    channel(10, true),
    channel(11, true),
    channel(12, true),
    channel(13, true),
]);

pub const BAND_DUAL: Plan = Plan::new(&[
    channel(1, true),
    channel(2, true),
    channel(3, true),
    channel(4, true),
    channel(5, true),
    channel(6, true),
    channel(7, true),
    channel(8, true),
    channel(9, true),
    channel(10, true),
    channel(11, true),
    channel(12, true),
    channel(13, true),
    channel(36, true),
    channel(40, true),
    channel(44, true),
    channel(48, true),
    channel(52, false),
    channel(56, false),
    channel(60, false),
    channel(64, false),
    channel(100, false),
    channel(104, false),
    channel(108, false),
    channel(112, false),
    channel(116, false),
    channel(120, false),
    channel(124, false),
    channel(128, false),
    channel(132, false),
    channel(136, false),
    channel(140, false),
    channel(144, false),
    channel(149, true),
    channel(153, true),
    channel(157, true),
    channel(161, true),
    channel(165, true),
]);

pub const fn hello(address: Address) -> Message<'static> {
    Message::Hello(Hello {
        version: VERSION,
        address,
        capabilities: CAPABILITY_CCMP,
    })
}

pub struct Sweep {
    channels: &'static [Channel],
    only: Option<u8>,
    dwell_ms: u16,
}

impl Sweep {
    pub fn new(scan: &Scan, plan: Plan) -> Result<Self, Refusal> {
        let only = match scan.channel {
            0 => None,
            number => {
                plan.find(number).ok_or(Refusal::NoChannel)?;
                Some(number)
            }
        };
        Ok(Self {
            channels: plan.0,
            only,
            dwell_ms: scan.dwell_ms,
        })
    }
}

impl Iterator for Sweep {
    type Item = (u8, u16, bool);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (entry, rest) = self.channels.split_first()?;
            self.channels = rest;
            if self.only.is_none_or(|number| number == entry.number) {
                return Some((entry.number, self.dwell_ms, entry.active));
            }
        }
    }
}

pub fn eapol_frame(
    out: &mut [u8],
    bssid: Address,
    station: Address,
    sequence: u16,
    eapol: &[u8],
) -> Option<usize> {
    let mut ethernet = [0u8; FRAME_MAX];
    let end = ETHERNET_HEADER + eapol.len();
    let target = ethernet.get_mut(..end)?;
    target[0..6].copy_from_slice(&bssid);
    target[6..12].copy_from_slice(&station);
    target[12..14].copy_from_slice(&ETHERTYPE_EAPOL.to_be_bytes());
    target[ETHERNET_HEADER..].copy_from_slice(eapol);
    from_ethernet(out, Direction::ToAccessPoint, bssid, target, sequence).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ieee80211::header::Header;

    #[test]
    fn per_ieee_802_11_the_2_4_ghz_sweep_covers_channels_1_to_13_and_refuses_others() {
        let all: Vec<_> = Sweep::new(
            &Scan {
                channel: 0,
                dwell_ms: 120,
            },
            BAND_2GHZ,
        )
        .unwrap()
        .collect();
        assert_eq!(all.len(), 13);
        assert_eq!(all[0], (1, 120, true));
        assert_eq!(all[12], (13, 120, true));
        let one: Vec<_> = Sweep::new(
            &Scan {
                channel: 6,
                dwell_ms: 50,
            },
            BAND_2GHZ,
        )
        .unwrap()
        .collect();
        assert_eq!(one, [(6, 50, true)]);
        assert!(matches!(
            Sweep::new(
                &Scan {
                    channel: 36,
                    dwell_ms: 50
                },
                BAND_2GHZ
            ),
            Err(Refusal::NoChannel)
        ));
    }

    #[test]
    fn per_ieee_802_11h_dfs_channels_scan_passively_and_other_5_ghz_channels_actively() {
        let all: Vec<_> = Sweep::new(
            &Scan {
                channel: 0,
                dwell_ms: 30,
            },
            BAND_DUAL,
        )
        .unwrap()
        .collect();
        assert!(all.contains(&(36, 30, true)));
        assert!(all.contains(&(100, 30, false)));
        assert!(all.contains(&(165, 30, true)));
        let one = Sweep::new(
            &Scan {
                channel: 52,
                dwell_ms: 30,
            },
            BAND_DUAL,
        )
        .unwrap()
        .collect::<Vec<_>>();
        assert_eq!(one, [(52, 30, false)]);
    }

    #[test]
    fn per_ieee_802_11_an_eapol_frame_is_addressed_to_the_bssid_from_the_station() {
        let bssid = [2, 0, 0, 0, 0, 3];
        let station = [2, 0, 0, 0, 0, 4];
        let mut air = [0u8; 200];
        let length = eapol_frame(&mut air, bssid, station, 7, &[1, 2, 3, 4]).unwrap();
        let (header, _) = Header::parse(&air[..length]).unwrap();
        assert_eq!(header.address1, bssid);
        assert_eq!(header.address2, station);
        assert_eq!(header.sequence, 7);
    }

    #[test]
    fn a_narrowed_plan_sweeps_only_channels_inside_its_range_and_an_empty_range_sweeps_nothing() {
        let scan = Scan {
            channel: 0,
            dwell_ms: 10,
        };
        let numbers = |plan| -> Vec<u8> {
            Sweep::new(&scan, plan)
                .unwrap()
                .map(|(number, _, _)| number)
                .collect()
        };
        assert_eq!(numbers(BAND_2GHZ.between(3, 7)), [3, 4, 5, 6, 7]);
        for (first, last) in [(1, 11), (5, 5), (12, 13)] {
            assert!(
                numbers(BAND_2GHZ.between(first, last))
                    .iter()
                    .all(|number| (first..=last).contains(number))
            );
        }
        assert!(numbers(BAND_2GHZ.between(14, 14)).is_empty());
        assert!(numbers(BAND_2GHZ.between(14, 1)).is_empty());
    }
}
