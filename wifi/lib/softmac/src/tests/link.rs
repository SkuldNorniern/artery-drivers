use crate::link::{self, BAND_2GHZ, BAND_DUAL, Sweep};
use ieee80211::header::Header;
use wifiport::VERSION;
use wifiport::message::{CAPABILITY_CCMP, Message, Refusal, Scan};

#[test]
fn hello_says_the_driver_protects_frames_itself() {
    let Message::Hello(hello) = link::hello([2, 0, 0, 0, 0, 1]) else {
        panic!("not a hello");
    };
    assert_eq!(hello.capabilities, CAPABILITY_CCMP);
    assert_eq!(hello.version, VERSION);
}

#[test]
fn a_scan_sweeps_every_channel_of_the_plan_or_the_one_asked_for_and_refuses_the_rest() {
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
fn a_dual_band_plan_reaches_5ghz_and_marks_radar_channels_passive() {
    let all: Vec<_> = Sweep::new(
        &Scan {
            channel: 0,
            dwell_ms: 30,
        },
        BAND_DUAL,
    )
    .unwrap()
    .collect();
    assert_eq!(all.len(), 38);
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
fn an_eapol_frame_goes_to_the_access_point_from_the_station() {
    let bssid = [2, 0, 0, 0, 0, 3];
    let station = [2, 0, 0, 0, 0, 4];
    let mut air = [0u8; 200];
    let length = link::eapol_frame(&mut air, bssid, station, 7, &[1, 2, 3, 4]).unwrap();
    let (header, _) = Header::parse(&air[..length]).unwrap();
    assert_eq!(header.address1, bssid);
    assert_eq!(header.address2, station);
    assert_eq!(header.sequence, 7);
}

#[test]
fn a_plan_narrowed_to_a_range_keeps_its_listed_channels_inside_it_and_may_end_up_empty() {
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
    assert_eq!(numbers(BAND_2GHZ.between(1, 11)).len(), 11);
    assert!(numbers(BAND_2GHZ.between(14, 14)).is_empty());
    assert!(BAND_2GHZ.between(14, 1).find(1).is_none());
    assert!(
        BAND_DUAL
            .between(36, 64)
            .find(52)
            .is_some_and(|entry| !entry.active)
    );
}
