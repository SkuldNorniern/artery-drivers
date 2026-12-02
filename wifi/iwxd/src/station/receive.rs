use super::layout::{
    self, INIT_COMPLETE_NOTIF, Id, MISSED_BEACONS_NOTIF, RX_MPDU_NOTIF, SCAN_COMPLETE_NOTIF,
    TX_COMMAND, TX_QUEUE_ID, missed_beacons,
};
use super::notify::{self, Mpdu};
use super::queue::TxQueue;
use crate::pcie::command::Incoming;
use alloc::vec::Vec;
use softmac::session::Received;

const PARKED_MAX: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Frame(Mpdu),
    ScanDone(bool),
    BeaconLoss,
    InitComplete,
}

#[derive(Debug)]
pub(super) enum Parked {
    Frame {
        data: Vec<u8>,
        channel: u8,
        rssi: i8,
        decrypted: bool,
    },
    ScanDone(bool),
    BeaconLoss,
    InitComplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    Frame(Received<'a>),
    ScanDone { completed: bool },
    BeaconLoss,
}

pub(super) fn classify(
    queue: &mut TxQueue,
    incoming: &Incoming,
    bytes: &mut [u8],
) -> Option<Class> {
    let group = match incoming.packet.group {
        layout::LONG => layout::LEGACY,
        other => other,
    };
    let id = Id::new(group, incoming.packet.command);
    if incoming.ticket.is_none() && id == TX_COMMAND {
        if u16::from(incoming.queue) == TX_QUEUE_ID {
            queue.complete(incoming.index);
        }
        return None;
    }
    match id {
        RX_MPDU_NOTIF => notify::rx_mpdu(bytes).map(Class::Frame),
        SCAN_COMPLETE_NOTIF => Some(Class::ScanDone(
            notify::scan_succeeded(bytes).unwrap_or(false),
        )),
        MISSED_BEACONS_NOTIF => notify::consecutive_missed_beacons(bytes)
            .ok()
            .filter(|count| *count >= missed_beacons::THRESHOLD)
            .map(|_| Class::BeaconLoss),
        INIT_COMPLETE_NOTIF => Some(Class::InitComplete),
        _ => None,
    }
}

pub(super) fn park(
    queue: &mut TxQueue,
    parked: &mut Vec<Parked>,
    incoming: &Incoming,
    bytes: &[u8],
) {
    let mut copy = bytes.to_vec();
    let Some(class) = classify(queue, incoming, &mut copy) else {
        return;
    };
    if parked.len() >= PARKED_MAX {
        return;
    }
    parked.push(match class {
        Class::Frame(mpdu) => Parked::Frame {
            data: copy[mpdu.start..mpdu.end].to_vec(),
            channel: mpdu.channel,
            rssi: mpdu.rssi,
            decrypted: mpdu.decrypted,
        },
        Class::ScanDone(completed) => Parked::ScanDone(completed),
        Class::BeaconLoss => Parked::BeaconLoss,
        Class::InitComplete => Parked::InitComplete,
    });
}
