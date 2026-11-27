use std::vec::Vec;

use crate::fake::Device;
use crate::probe::{self, SYS_CFG};
use rtlusb::bus::Registers;
use usbgrant::descriptor::Error as DescriptorError;

const CLASS_VENDOR: u8 = 0xFF;
const BULK: u8 = 0x02;
const INTERRUPT: u8 = 0x03;

fn endpoint(address: u8, attributes: u8) -> [u8; 7] {
    [7, 5, address, attributes, 0x40, 0x00, 0]
}

fn interface(number: u8, alternate: u8, class: u8, endpoints: u8) -> [u8; 9] {
    [9, 4, number, alternate, endpoints, class, 0, 0, 0]
}

fn configuration(parts: &[&[u8]]) -> Vec<u8> {
    let body: Vec<u8> = parts.concat();
    let total = (body.len() + 9) as u16;
    let [low, high] = total.to_le_bytes();
    let mut out = vec![9, 2, low, high, 1, 1, 0, 0x80, 50];
    out.extend_from_slice(&body);
    out
}

fn wireless(bulk_in: &[u8], bulk_out: &[u8]) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    parts.push(interface(0, 0, CLASS_VENDOR, 0).to_vec());
    for address in bulk_in.iter().chain(bulk_out) {
        parts.push(endpoint(*address, BULK).to_vec());
    }
    let slices: Vec<&[u8]> = parts.iter().map(|part| part.as_slice()).collect();
    configuration(&slices)
}

fn probed(configuration: Vec<u8>) -> Result<probe::Probe, probe::Error> {
    let mut device = Device {
        configuration,
        ..Device::default()
    };
    device.registers.insert(SYS_CFG, 0x78);
    probe::probe(&mut Registers::new(&mut device))
}

#[test]
fn probe_reports_the_bulk_pipes_and_the_configuration_register() {
    let found = probed(wireless(&[0x81], &[0x02, 0x03])).expect("probe");
    assert_eq!(found.pipes.inbound_count(), 1);
    assert_eq!(found.pipes.outbound(1).map(|pipe| pipe.address), Some(0x03));
    assert_eq!(found.sys_cfg, 0x78);
}

#[test]
fn a_class_interface_ahead_of_the_vendor_one_is_skipped() {
    let storage = interface(0, 0, 0x08, 2);
    let vendor = interface(1, 0, CLASS_VENDOR, 2);
    let bytes = configuration(&[
        &storage,
        &endpoint(0x81, BULK),
        &endpoint(0x02, BULK),
        &vendor,
        &endpoint(0x83, BULK),
        &endpoint(0x04, BULK),
    ]);
    let found = probed(bytes).expect("probe");
    assert_eq!(found.pipes.inbound(0).map(|pipe| pipe.address), Some(0x83));
    assert_eq!(found.pipes.outbound(0).map(|pipe| pipe.address), Some(0x04));
}

#[test]
fn an_interface_without_a_bulk_out_pipe_is_refused() {
    assert_eq!(
        probed(wireless(&[0x81], &[])),
        Err(probe::Error::Descriptor(DescriptorError::NoBulk))
    );
}

#[test]
fn interrupt_endpoints_are_not_taken_as_bulk_pipes() {
    let head = interface(0, 0, CLASS_VENDOR, 3);
    let bytes = configuration(&[
        &head,
        &endpoint(0x81, BULK),
        &endpoint(0x82, INTERRUPT),
        &endpoint(0x02, BULK),
    ]);
    let found = probed(bytes).expect("probe");
    assert_eq!(found.pipes.inbound_count(), 1);
}

#[test]
fn a_descriptor_running_past_the_configuration_is_refused() {
    let mut bytes = wireless(&[0x81], &[0x02]);
    let last = bytes.len() - 7;
    bytes[last] = 40;
    assert_eq!(
        probed(bytes),
        Err(probe::Error::Descriptor(DescriptorError::Malformed))
    );
}
