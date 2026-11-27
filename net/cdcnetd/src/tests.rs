extern crate std;

use crate::attach::{Error, attach};
use crate::descriptor::{self, Endpoint, Function, Kind};
use crate::engine::{Buffer, Engine, Lane, Memory, Outcome, Request, Transfer};
use crate::ncm::{self, Ntb};
use nicport::message::{Frame, SlotRef};
use nicport::pool::Layout;
use std::vec;
use std::vec::Vec;
use usbgrant::bus::{Control, Fault};

const LAYOUT: Layout = Layout {
    receive_slots: 4,
    transmit_slots: 4,
    slot_bytes: 2048,
};
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

fn configuration(subclass: u8, value: u8) -> Vec<u8> {
    let mut bytes = vec![9, 2, 0, 0, 2, value, 0, 0x80, 50];
    bytes.extend([9, 4, 0, 0, 1, 2, subclass, 0, 0]);
    bytes.extend([5, 0x24, 0x00, 0x10, 0x01]);
    bytes.extend([5, 0x24, 0x06, 0, 1]);
    bytes.extend([13, 0x24, 0x0F, 4, 0, 0, 0, 0, 0xEA, 0x05, 0, 0, 0]);
    bytes.extend([7, 5, 0x81, 3, 16, 0, 11]);
    bytes.extend([9, 4, 1, 0, 0, 0x0A, 0, 0, 0]);
    bytes.extend([9, 4, 1, 1, 2, 0x0A, 0, 0, 0]);
    bytes.extend([7, 5, 0x82, 2, 0, 2, 0]);
    bytes.extend([7, 5, 0x03, 2, 0, 2, 0]);
    let total = bytes.len() as u16;
    bytes[2..4].copy_from_slice(&total.to_le_bytes());
    bytes
}

fn mac_string() -> Vec<u8> {
    let mut bytes = vec![26, 3];
    for digit in "525400123456".bytes() {
        bytes.extend([digit, 0]);
    }
    bytes
}

fn function(kind: Kind) -> Function {
    Function {
        kind,
        control: 0,
        data: 1,
        data_alternate: 1,
        notify: Some(Endpoint {
            address: 0x81,
            max_packet: 16,
        }),
        bulk_in: Endpoint {
            address: 0x82,
            max_packet: 512,
        },
        bulk_out: Endpoint {
            address: 0x03,
            max_packet: 512,
        },
        mac_string: 4,
    }
}

#[test]
fn an_ecm_configuration_yields_its_control_and_data_interfaces() {
    let found = descriptor::parse(&configuration(0x06, 1)).unwrap();
    assert_eq!(found, function(Kind::Ecm));
}

#[test]
fn an_ncm_configuration_is_told_apart_by_its_subclass() {
    let found = descriptor::parse(&configuration(0x0D, 1)).unwrap();
    assert_eq!(found.kind, Kind::Ncm);
}

#[test]
fn a_configuration_without_the_ethernet_descriptor_has_no_address_to_read() {
    let mut bytes = configuration(0x06, 1);
    bytes.drain(9 + 9 + 5 + 5..9 + 9 + 5 + 5 + 13);
    let total = bytes.len() as u16;
    bytes[2..4].copy_from_slice(&total.to_le_bytes());
    assert_eq!(
        descriptor::parse(&bytes),
        Err(descriptor::Error::NoEthernetDescriptor)
    );
}

#[test]
fn a_union_naming_another_data_interface_is_refused() {
    let mut bytes = configuration(0x06, 1);
    bytes[9 + 9 + 5 + 4] = 7;
    assert_eq!(
        descriptor::parse(&bytes),
        Err(descriptor::Error::NoDataEndpoints)
    );
}

#[test]
fn a_descriptor_that_runs_past_the_buffer_is_malformed() {
    let mut bytes = configuration(0x06, 1);
    bytes.truncate(bytes.len() - 3);
    assert_eq!(descriptor::parse(&bytes), Err(descriptor::Error::Malformed));
}

#[test]
fn a_mac_spelled_in_utf16_hex_is_read_back() {
    assert_eq!(descriptor::mac_from_string(&mac_string()), Some(MAC));
}

#[test]
fn a_mac_string_with_a_non_hex_digit_is_refused() {
    let mut bytes = mac_string();
    bytes[2] = b'z';
    assert_eq!(descriptor::mac_from_string(&bytes), None);
}

struct Scripted {
    configurations: Vec<Vec<u8>>,
    active: u8,
    calls: Vec<[u8; 8]>,
    alternates: Vec<(u8, u8)>,
    ncm: bool,
    stall_filter: bool,
}

impl Scripted {
    fn new(subclass: u8) -> Self {
        Self {
            configurations: vec![configuration(0x0D + 1, 2), configuration(subclass, 1)],
            active: 1,
            calls: Vec::new(),
            alternates: Vec::new(),
            ncm: subclass == 0x0D,
            stall_filter: false,
        }
    }
}

fn parameters() -> Vec<u8> {
    let mut bytes = vec![0u8; 28];
    bytes[0] = 28;
    bytes[4..8].copy_from_slice(&16384u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&8192u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&4u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&2u16.to_le_bytes());
    bytes[24..26].copy_from_slice(&4u16.to_le_bytes());
    bytes
}

impl Control for Scripted {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        self.calls.push(setup);
        let value = u16::from_le_bytes([setup[2], setup[3]]);
        let reply: Vec<u8> = match (setup[0], setup[1]) {
            (0x80, 0x08) => vec![self.active],
            (0x80, 0x06) => match value >> 8 {
                1 => {
                    let mut device = vec![0u8; 18];
                    device[17] = 2;
                    device
                }
                2 => self.configurations[usize::from(value & 0xFF)].clone(),
                _ if value == 0x0300 => vec![4, 3, 0x09, 0x04],
                _ if value == 0x0304 => mac_string(),
                _ => return Err(Fault::Stalled),
            },
            (0xA1, 0x80) if self.ncm => parameters(),
            (0x21, 0x86) if self.ncm => return Ok(data.len()),
            (0x21, 0x43) if !self.stall_filter => return Ok(0),
            _ => return Err(Fault::Stalled),
        };
        let count = reply.len().min(data.len());
        data[..count].copy_from_slice(&reply[..count]);
        Ok(count)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        self.alternates.push((interface, alternate));
        Ok(())
    }

    fn pause(&mut self, _: u32) {}
}

#[test]
fn attaching_reads_the_active_configuration_and_not_the_first_one() {
    let mut device = Scripted::new(0x06);
    let attached = attach(&mut device).unwrap();
    assert_eq!(attached.function.kind, Kind::Ecm);
    assert_eq!(attached.mac, MAC);
    assert_eq!(device.alternates, vec![(1, 1)]);
}

#[test]
fn attaching_an_ncm_function_sizes_the_input_blocks_it_will_be_sent() {
    let mut device = Scripted::new(0x0D);
    let attached = attach(&mut device).unwrap();
    assert_eq!(attached.function.kind, Kind::Ncm);
    assert_eq!(attached.in_size, 4096);
    assert_eq!(attached.limits.unwrap().out_divisor, 4);
    assert!(device.calls.iter().any(|setup| setup[1] == 0x86));
}

#[test]
fn a_device_that_stalls_the_packet_filter_still_attaches() {
    let mut device = Scripted::new(0x06);
    device.stall_filter = true;
    assert!(attach(&mut device).is_ok());
}

#[test]
fn a_device_with_no_active_configuration_descriptor_is_refused() {
    let mut device = Scripted::new(0x06);
    device.active = 9;
    assert_eq!(attach(&mut device), Err(Error::NoConfiguration));
}

fn limits() -> ncm::Parameters {
    ncm::parameters(&parameters()).unwrap()
}

#[test]
fn an_ntb_built_for_the_device_parses_back_to_the_datagram() {
    let datagram: Vec<u8> = (0..60).collect();
    let mut block = [0u8; 256];
    let built = ncm::build(&mut block, 7, &datagram, &limits()).unwrap();
    let ntb = Ntb::parse(&block[..built]).unwrap();
    let (offset, length) = ntb.datagram(&block, 0).unwrap();
    assert_eq!(&block[offset..offset + length], datagram.as_slice());
    assert_eq!(ntb.datagram(&block, 1), None);
    assert_eq!(offset % 4, 2);
}

#[test]
fn an_ntb_with_the_wrong_signature_is_refused() {
    let mut block = [0u8; 256];
    let built = ncm::build(&mut block, 1, &[1; 60], &limits()).unwrap();
    block[0] = b'X';
    assert_eq!(Ntb::parse(&block[..built]), Err(ncm::Error::Signature));
}

#[test]
fn an_ntb_naming_a_datagram_past_its_block_is_refused() {
    let mut block = [0u8; 256];
    let built = ncm::build(&mut block, 1, &[1; 60], &limits()).unwrap();
    let table = usize::from(u16::from_le_bytes([block[10], block[11]]));
    block[table + 10..table + 12].copy_from_slice(&500u16.to_le_bytes());
    assert_eq!(Ntb::parse(&block[..built]), Err(ncm::Error::Table));
}

#[test]
fn an_ntb_larger_than_the_device_accepts_is_not_built() {
    let mut block = [0u8; 256];
    let mut small = limits();
    small.out_max = 64;
    assert_eq!(ncm::build(&mut block, 1, &[1; 60], &small), None);
}

struct Rig {
    pool: Vec<u8>,
    scratch: Vec<u8>,
}

impl Rig {
    fn new() -> Self {
        Self {
            pool: vec![0; LAYOUT.bytes() as usize],
            scratch: vec![0; 8192],
        }
    }

    fn memory(&mut self) -> Memory<'_> {
        Memory {
            pool: &mut self.pool,
            scratch: &mut self.scratch,
        }
    }
}

fn region(request: Request) -> (Lane, u8, Buffer, usize, usize) {
    match request.transfer {
        Transfer::Region {
            buffer,
            offset,
            length,
        } => (request.lane, request.endpoint, buffer, offset, length),
        Transfer::Interrupt { .. } => panic!("not a region transfer"),
    }
}

fn started(kind: Kind) -> (Engine, Rig) {
    let limits = (kind == Kind::Ncm).then(limits);
    let mut engine = Engine::new(function(kind), LAYOUT, limits, 4096);
    let mut rig = Rig::new();
    let first = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(first.lane, Lane::Notify);
    (engine, rig)
}

#[test]
fn an_ecm_frame_lands_in_the_receive_slot_the_device_was_pointed_at() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    let request = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(
        region(request),
        (Lane::Receive, 0x82, Buffer::Pool, 0, 2048)
    );
    engine.finished(Lane::Receive, Outcome::Moved(98), &mut rig.memory());
    let mut frames = [Frame {
        slot: SlotRef {
            slot: 0,
            generation: 0,
        },
        length: 0,
    }; 4];
    assert_eq!(engine.reap_received(&mut rig.memory(), &mut frames), 1);
    assert_eq!((frames[0].slot.slot, frames[0].length), (0, 98));
}

#[test]
fn the_next_receive_goes_to_another_slot_until_one_is_returned() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    for expected in 0..4 {
        let request = engine.next_request(&mut rig.memory()).unwrap();
        assert_eq!(region(request).3, expected * 2048);
        engine.finished(Lane::Receive, Outcome::Moved(60), &mut rig.memory());
    }
    assert!(engine.next_request(&mut rig.memory()).is_none());
    assert!(engine.repost(SlotRef {
        slot: 2,
        generation: 9
    }));
    let request = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(region(request).3, 2 * 2048);
    engine.finished(Lane::Receive, Outcome::Moved(60), &mut rig.memory());
    let mut frames = [Frame {
        slot: SlotRef {
            slot: 0,
            generation: 0,
        },
        length: 0,
    }; 8];
    let count = engine.reap_received(&mut rig.memory(), &mut frames);
    assert_eq!(frames[count - 1].slot.generation, 9);
}

#[test]
fn a_failed_receive_returns_its_slot_instead_of_reporting_a_frame() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    let request = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(region(request).3, 0);
    engine.finished(Lane::Receive, Outcome::Failed, &mut rig.memory());
    let again = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(region(again).3, 0);
}

fn next_transmit(engine: &mut Engine, rig: &mut Rig) -> Request {
    for _ in 0..8 {
        let request = engine.next_request(&mut rig.memory()).unwrap();
        if request.lane == Lane::Transmit {
            return request;
        }
    }
    panic!("no transmit request");
}

fn transmit_frame(engine: &mut Engine, slot: u32, length: u16) {
    assert!(engine.transmit(Frame {
        slot: SlotRef {
            slot,
            generation: 3
        },
        length
    }));
}

#[test]
fn an_ecm_frame_is_sent_from_its_pool_slot_in_place() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    transmit_frame(&mut engine, 5, 100);
    let request = next_transmit(&mut engine, &mut rig);
    assert_eq!(
        region(request),
        (Lane::Transmit, 0x03, Buffer::Pool, 5 * 2048, 100)
    );
    engine.finished(Lane::Transmit, Outcome::Moved(100), &mut rig.memory());
    let mut done = [SlotRef {
        slot: 0,
        generation: 0,
    }; 4];
    assert_eq!(engine.reap_transmitted(&mut done), 1);
    assert_eq!((done[0].slot, done[0].generation), (5, 3));
}

#[test]
fn an_ecm_frame_that_fills_its_last_packet_is_ended_with_a_zero_length_transfer() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    transmit_frame(&mut engine, 4, 1024);
    let first = next_transmit(&mut engine, &mut rig);
    assert_eq!(region(first).4, 1024);
    engine.finished(Lane::Transmit, Outcome::Moved(1024), &mut rig.memory());
    let second = next_transmit(&mut engine, &mut rig);
    assert_eq!(region(second).4, 0);
    engine.finished(Lane::Transmit, Outcome::Moved(0), &mut rig.memory());
    let mut done = [SlotRef {
        slot: 0,
        generation: 0,
    }; 4];
    assert_eq!(engine.reap_transmitted(&mut done), 1);
}

#[test]
fn a_failed_send_still_returns_the_slot_to_its_owner() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    transmit_frame(&mut engine, 6, 64);
    let _ = next_transmit(&mut engine, &mut rig);
    engine.finished(Lane::Transmit, Outcome::Failed, &mut rig.memory());
    let mut done = [SlotRef {
        slot: 0,
        generation: 0,
    }; 4];
    assert_eq!(engine.reap_transmitted(&mut done), 1);
    assert_eq!(done[0].slot, 6);
}

#[test]
fn a_frame_for_a_receive_slot_or_too_long_for_its_slot_is_not_queued() {
    let (mut engine, _rig) = started(Kind::Ecm);
    let slot = |slot| SlotRef {
        slot,
        generation: 1,
    };
    assert!(!engine.transmit(Frame {
        slot: slot(1),
        length: 60
    }));
    assert!(!engine.transmit(Frame {
        slot: slot(5),
        length: 4096
    }));
    assert!(!engine.transmit(Frame {
        slot: slot(5),
        length: 0
    }));
}

#[test]
fn a_connection_notification_moves_the_link_and_is_reported_once() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    assert!(engine.link_up());
    let down = [0xA1, 0x00, 0, 0, 0, 0, 0, 0];
    engine.finished(
        Lane::Notify,
        Outcome::Notification(&down),
        &mut rig.memory(),
    );
    assert!(!engine.link_up());
    assert_eq!(engine.link_changed(), Some(false));
    assert_eq!(engine.link_changed(), None);
    let up = [0xA1, 0x00, 1, 0, 0, 0, 0, 0];
    engine.finished(Lane::Notify, Outcome::Notification(&up), &mut rig.memory());
    assert_eq!(engine.link_changed(), Some(true));
}

#[test]
fn a_speed_notification_sets_the_reported_megabits() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    let mut speed = [0u8; 16];
    speed[0] = 0xA1;
    speed[1] = 0x2A;
    speed[8..12].copy_from_slice(&1_000_000_000u32.to_le_bytes());
    engine.finished(
        Lane::Notify,
        Outcome::Notification(&speed),
        &mut rig.memory(),
    );
    assert_eq!(engine.megabits(), 1000);
}

#[test]
fn the_notification_endpoint_is_read_again_after_each_notification() {
    let (mut engine, mut rig) = started(Kind::Ecm);
    engine.finished(
        Lane::Notify,
        Outcome::Notification(&[0xA1, 0x00, 1, 0, 0, 0, 0, 0]),
        &mut rig.memory(),
    );
    let mut lanes = Vec::new();
    while let Some(request) = engine.next_request(&mut rig.memory()) {
        lanes.push(request.lane);
        if request.lane == Lane::Receive {
            break;
        }
    }
    assert_eq!(lanes, vec![Lane::Notify, Lane::Receive]);
}

#[test]
fn an_ncm_block_is_unpacked_into_one_receive_slot_per_datagram() {
    let (mut engine, mut rig) = started(Kind::Ncm);
    let request = engine.next_request(&mut rig.memory()).unwrap();
    assert_eq!(
        region(request),
        (Lane::Receive, 0x82, Buffer::Scratch, 0, 4096)
    );
    let first: Vec<u8> = (0..70).collect();
    let second: Vec<u8> = (100..160).collect();
    let mut block = vec![0u8; 256];
    block[..4].copy_from_slice(b"NCMH");
    block[4..6].copy_from_slice(&12u16.to_le_bytes());
    block[8..10].copy_from_slice(&200u16.to_le_bytes());
    block[10..12].copy_from_slice(&160u16.to_le_bytes());
    block[16..16 + 70].copy_from_slice(&first);
    block[88..88 + 60].copy_from_slice(&second);
    block[160..164].copy_from_slice(b"NCM0");
    block[164..166].copy_from_slice(&24u16.to_le_bytes());
    for (at, (offset, length)) in [(168, (16u16, 70u16)), (172, (88, 60))] {
        block[at..at + 2].copy_from_slice(&offset.to_le_bytes());
        block[at + 2..at + 4].copy_from_slice(&length.to_le_bytes());
    }
    rig.scratch[..200].copy_from_slice(&block[..200]);
    engine.finished(Lane::Receive, Outcome::Moved(200), &mut rig.memory());
    let mut frames = [Frame {
        slot: SlotRef {
            slot: 0,
            generation: 0,
        },
        length: 0,
    }; 4];
    assert_eq!(engine.reap_received(&mut rig.memory(), &mut frames), 2);
    assert_eq!((frames[0].slot.slot, frames[0].length), (0, 70));
    assert_eq!((frames[1].slot.slot, frames[1].length), (1, 60));
    assert_eq!(&rig.pool[..70], first.as_slice());
    assert_eq!(&rig.pool[2048..2048 + 60], second.as_slice());
}

#[test]
fn an_ncm_send_wraps_the_pool_frame_in_a_block_in_the_scratch_area() {
    let (mut engine, mut rig) = started(Kind::Ncm);
    let datagram: Vec<u8> = (0..90).collect();
    rig.pool[4 * 2048..4 * 2048 + 90].copy_from_slice(&datagram);
    transmit_frame(&mut engine, 4, 90);
    let request = next_transmit(&mut engine, &mut rig);
    let (_, endpoint, buffer, offset, length) = region(request);
    assert_eq!((endpoint, buffer, offset), (0x03, Buffer::Scratch, 4096));
    let block = &rig.scratch[offset..offset + length];
    let ntb = Ntb::parse(block).unwrap();
    let (at, size) = ntb.datagram(block, 0).unwrap();
    assert_eq!(&block[at..at + size], datagram.as_slice());
}
