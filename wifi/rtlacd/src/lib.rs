#![cfg_attr(not(test), no_std)]

pub mod device;
pub mod firmware;
pub mod regs;
pub mod rxdesc;
pub mod txdesc;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod rig;

extern crate alloc;

use crate::device::{Device, Images, receive};
use crate::firmware::{CHIP, Image, ROLE_FIRMWARE, ROLE_TABLES, VERSION};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_PEER_CLOSED, WAIT_SOURCE_CHANNEL_READABLE,
    WAIT_STATUS_READY, WAIT_TIMEOUT_NONE, WaitEvent,
};
#[cfg(target_os = "artery")]
use artery_panic as _;
use artery_program::line::{Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit, kernel as machine, require};
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;
use rtlusb::tables::Tables;
use softmac::blob;
use softmac::cipher::Cipher;
use softmac::link::BAND_DUAL;
use softmac::ports::Ports;
use softmac::session::Session;
use usbgrant::bus::{Pipe, Pipes};
use usbgrant::interface::Interface;
use wifiport::assembler::Assembler;

#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const CONTROL_KEY: u64 = 2;
const CONTROL_CLOSED_KEY: u64 = 3;
const WIFI_KEY: u64 = 4;
const WIFI_CLOSED_KEY: u64 = 5;
const NIC_KEY: u64 = 6;
const NIC_CLOSED_KEY: u64 = 7;
const RECEIVE_BYTES: usize = 16384;

const CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};

fn fail(kernel: &mut Kernel, console: CapabilityHandle, what: &[u8], why: &[u8]) -> ! {
    write(
        kernel,
        console,
        &[
            Part::Text(b"rtlacd: "),
            Part::Text(what),
            Part::Text(b": "),
            Part::Text(why),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, 1)
}

fn milliseconds() -> u64 {
    monotonic_ns().map_or(0, |nanos| nanos / 1_000_000)
}

pub fn run() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let interface = require(&mut kernel, CAPABILITY_USB_INTERFACE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let connector = require(&mut kernel, CONNECTOR);
    let Some(session) = blob::open_session(&mut kernel, &connector) else {
        fail(&mut kernel, console, b"firmware", b"no session");
    };
    let mut ask = |role: &'static [u8]| {
        blob::fetch(
            &mut kernel,
            &session,
            &Request {
                chip: CHIP,
                role,
                version: VERSION,
            },
        )
    };
    let (firmware, tables) = match (ask(ROLE_FIRMWARE), ask(ROLE_TABLES)) {
        (Ok(firmware), Ok(tables)) => (firmware, tables),
        (Err(why), _) | (_, Err(why)) => fail(&mut machine(), console, b"firmware", why),
    };
    let images = match (Image::parse(firmware), Tables::parse(tables)) {
        (Ok(firmware), Ok(tables)) => Images { firmware, tables },
        (Err(_), _) => fail(&mut machine(), console, b"firmware", b"image invalid"),
        (_, Err(_)) => fail(&mut machine(), console, b"tables", b"container invalid"),
    };
    let usb = match Interface::open(machine(), interface, RECEIVE_BYTES) {
        Ok(usb) => usb,
        Err(error) => fail(&mut machine(), console, b"usb", error.reason()),
    };
    let mut device = match Device::open(usb, &images) {
        Ok(device) => device,
        Err(error) => fail(&mut machine(), console, b"open", error.reason()),
    };
    let mut kernel = machine();
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"rtlacd: firmware "),
            Part::Number(u32::from(images.firmware.version)),
            Part::Text(b" running, "),
            Part::Number(device.endpoints.transmit_count as u32),
            Part::Text(b" bulk out endpoints, "),
            Part::Text(if device.plan == BAND_DUAL {
                b"2.4 and 5 GHz\n"
            } else {
                b"2.4 GHz\n"
            }),
        ],
    );
    let Some(mut ports) = Ports::new(machine()) else {
        device.stop();
        fail(
            &mut machine(),
            console,
            b"ports",
            b"packet pool did not map",
        );
    };
    let address = device.address;
    let inbound = Pipe::bulk(device.endpoints.receive.address);
    let bus = &mut device.registers.bus;
    if !(bus.watch(control, CONTROL_KEY, WAIT_SOURCE_CHANNEL_READABLE)
        && bus.watch(control, CONTROL_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED))
    {
        device.stop();
        fail(&mut machine(), console, b"wait", b"control not watched");
    }
    let mut station = Session::new(address, device.plan, Cipher::Software);
    let mut assembler = Assembler::new();
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        let _ = device.registers.bus.submit_in(inbound, RECEIVE_BYTES);
        let now = milliseconds();
        let timeout = station.deadline().map_or(WAIT_TIMEOUT_NONE, |deadline| {
            i64::try_from(deadline.saturating_sub(now)).unwrap_or(i64::MAX)
        });
        let mut events = [WaitEvent::empty(); 8];
        if !device.registers.bus.wait_events(&mut events, timeout) {
            break;
        }
        let ready = |key: u64| {
            events
                .iter()
                .any(|event| event.key == key && event.status == WAIT_STATUS_READY)
        };
        if ready(CONTROL_CLOSED_KEY) {
            break;
        }
        if ready(CONTROL_KEY) {
            match receive_service_input(&mut kernel, &control) {
                Some(ServiceInput::Stop) => break,
                Some(ServiceInput::Session(endpoint)) => {
                    let bus = &mut device.registers.bus;
                    bus.watch(endpoint, WIFI_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    bus.watch(endpoint, WIFI_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
                    ports.open_wifi(endpoint, address);
                }
                Some(ServiceInput::NicSession(endpoint)) => {
                    let bus = &mut device.registers.bus;
                    bus.watch(endpoint, NIC_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    bus.watch(endpoint, NIC_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
                    ports.open_nic(endpoint, address, station.carrier());
                }
                None => {}
            }
        }
        if ready(WIFI_CLOSED_KEY) {
            ports.close_wifi();
        }
        if ready(NIC_CLOSED_KEY) {
            ports.close_nic();
        }
        if device.registers.bus.gone() {
            break;
        }
        let channel = device.channel();
        let _ = device.registers.bus.collect_with(inbound, &mut |buffer| {
            for packet in receive(channel, buffer) {
                station.receive(&mut ports, &packet);
            }
        });
        let now = milliseconds();
        ports.serve_stack(&mut assembler, &mut station, &mut device, now);
        ports.serve_nic(&mut station, &mut device);
        station.tick(&mut device, &mut ports, now);
        if let Some((endpoint, bytes)) = device.queue.start() {
            let _ = device.registers.bus.send(Pipe::bulk(endpoint), bytes);
            device.queue.finish();
        }
    }
    device.stop();
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
