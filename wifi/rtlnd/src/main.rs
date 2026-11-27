#![no_main]
#![no_std]

extern crate alloc;

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_PEER_CLOSED, WAIT_SOURCE_CHANNEL_READABLE,
    WAIT_STATUS_READY, WAIT_TIMEOUT_NONE, WaitEvent,
};
use artery_panic as _;
use artery_program::line::{Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit, kernel as machine, require};
use artery_syscall::heap::Allocator;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;
use rtlnd::device::{Device, Images, receive};
use rtlnd::firmware::{CHIP, Image, ROLE_FIRMWARE, ROLE_TABLES, VERSION};
use rtlusb::hardware::Usb;
use rtlusb::queue::UNIT_BYTES;
use rtlusb::tables::Tables;
use softmac::blob;
use softmac::link::BAND_2GHZ;
use softmac::ports::Ports;
use softmac::session::Session;
use wifiport::assembler::Assembler;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const CONTROL_KEY: u64 = 2;
const CONTROL_CLOSED_KEY: u64 = 3;
const WIFI_KEY: u64 = 4;
const WIFI_CLOSED_KEY: u64 = 5;
const NIC_KEY: u64 = 6;
const NIC_CLOSED_KEY: u64 = 7;
const RECEIVE_BYTES: usize = 16384;
const TRANSMIT_BYTES: usize = UNIT_BYTES.next_multiple_of(4096);

const CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};

fn fail(kernel: &mut Kernel, console: CapabilityHandle, what: &[u8], why: &[u8]) -> ! {
    write(
        kernel,
        console,
        &[
            Part::Text(b"rtlnd: "),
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

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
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
    let Some(usb) = Usb::open(machine(), interface, RECEIVE_BYTES, TRANSMIT_BYTES) else {
        fail(&mut machine(), console, b"usb", b"memory or wait refused");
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
            Part::Text(b"rtlnd: firmware "),
            Part::Number(u32::from(images.firmware.version)),
            Part::Text(b"."),
            Part::Number(u32::from(images.firmware.subversion)),
            Part::Text(b" running, "),
            Part::Number(device.endpoints.transmit_count as u32),
            Part::Text(b" bulk out endpoints\n"),
        ],
    );
    let Some(mut ports) = Ports::new(machine()) else {
        device.stop(&images.tables);
        fail(
            &mut machine(),
            console,
            b"ports",
            b"packet pool did not map",
        );
    };
    let address = device.address;
    let bus = &mut device.registers.bus;
    bus.set_receive_endpoint(device.endpoints.receive.address);
    if !(bus.watch(control, CONTROL_KEY, WAIT_SOURCE_CHANNEL_READABLE)
        && bus.watch(control, CONTROL_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED))
    {
        device.stop(&images.tables);
        fail(&mut machine(), console, b"wait", b"control not watched");
    }
    let mut station = Session::new(address, BAND_2GHZ);
    let mut assembler = Assembler::new();
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        device.registers.bus.receive_ready();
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
        if let Some(buffer) = device.registers.bus.received() {
            for packet in receive(channel, buffer) {
                station.receive(&mut ports, &packet);
            }
            device.registers.bus.release();
        }
        let now = milliseconds();
        ports.serve_stack(&mut assembler, &mut station, &mut device, now);
        ports.serve_nic(&mut station, &mut device);
        station.tick(&mut device, &mut ports, now);
        if device.registers.bus.transmitted().is_some() {
            device.queue.finish();
        }
        if let Some((endpoint, bytes)) = device.queue.start()
            && !device.registers.bus.transmit(endpoint, bytes)
        {
            device.queue.finish();
        }
    }
    device.stop(&images.tables);
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
