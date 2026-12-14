#![cfg_attr(not(test), no_std)]

pub mod bringup;
pub mod calib;
pub mod channel;
pub mod chip;
pub mod driver;
pub mod eeprom;
pub mod error;
pub mod firmware;
pub mod htc;
pub mod ini;
pub mod keys;
pub mod mac;
pub mod radio;
pub mod regs;
pub mod reset;
pub mod rx;
pub mod station;
pub mod stream;
pub mod transport;
pub mod tx;
pub mod wmi;

pub mod hardware;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod fixtures;

extern crate alloc;

use crate::channel::Channel;
use crate::driver::Driver;
use crate::hardware::{BULK_BYTES, Usb};
use crate::radio::Radio;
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
use softmac::blob;
use softmac::cipher::Cipher;
use softmac::link::BAND_2GHZ;
use softmac::ports::Ports;
use softmac::session::{Received, Session};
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
const CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};
const CHIP: &[u8] = b"ar9271";
const ROLE: &[u8] = b"htc";
const VERSION: &[u8] = b"1.4.0";

fn milliseconds() -> u64 {
    monotonic_ns().map_or(0, |nanos| nanos / 1_000_000)
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, what: &[u8], why: &[u8]) -> ! {
    write(
        kernel,
        console,
        &[
            Part::Text(b"ath9kd: "),
            Part::Text(what),
            Part::Text(b": "),
            Part::Text(why),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, 1)
}

pub fn run() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let grant = require(&mut kernel, CAPABILITY_USB_INTERFACE);
    let connector = require(&mut kernel, CONNECTOR);
    let Some(session_channel) = blob::open_session(&mut kernel, &connector) else {
        fail(&mut kernel, console, b"firmware", b"no session");
    };
    let request = Request {
        chip: CHIP,
        role: ROLE,
        version: VERSION,
    };
    let image = match blob::fetch(&mut kernel, &session_channel, &request) {
        Ok(image) => image,
        Err(why) => fail(&mut kernel, console, b"firmware", why),
    };
    let interface = match Interface::open(machine(), grant, BULK_BYTES) {
        Ok(interface) => interface,
        Err(error) => fail(&mut kernel, console, b"usb", error.reason()),
    };
    let (wmi, version, endpoints) = match bringup::start(Usb::new(interface), image) {
        Ok(started) => started,
        Err(_) => fail(&mut kernel, console, b"bring-up", b"target did not start"),
    };
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"ath9kd: firmware "),
            Part::Number(u32::from(version.major)),
            Part::Text(b"."),
            Part::Number(u32::from(version.minor)),
            Part::Text(b" command channel up\n"),
        ],
    );
    let mut radio = match Radio::open(wmi, endpoints) {
        Ok(radio) => radio,
        Err(_) => fail(
            &mut kernel,
            console,
            b"chip",
            b"not an AR9271 or EEPROM unreadable",
        ),
    };
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"ath9kd: AR9271 revision "),
            Part::Number(radio.chip.revision),
            Part::Text(b" EEPROM revision "),
            Part::Number(u32::from(radio.eeprom.revision())),
            Part::Text(b"\n"),
        ],
    );
    let Some(first) = Channel::new(Channel::FIRST) else {
        fail(&mut kernel, console, b"channel", b"no first channel");
    };
    if radio.tune(first, milliseconds()).is_err() || radio.attach().is_err() {
        fail(
            &mut kernel,
            console,
            b"radio",
            b"reset or calibration did not complete",
        );
    }
    let address = radio.address;
    let mut driver = Driver::new(radio);
    let Some(mut ports) = Ports::new(machine()) else {
        fail(&mut kernel, console, b"ports", b"packet pool did not map");
    };
    let usb = driver.radio.wmi.transport().interface();
    if !(usb.watch(control, CONTROL_KEY, WAIT_SOURCE_CHANNEL_READABLE)
        && usb.watch(control, CONTROL_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED))
    {
        fail(&mut kernel, console, b"wait", b"control not watched");
    }
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"ath9kd: tuned channel "),
            Part::Number(u32::from(first.number())),
            Part::Text(b", calibrated, receive enabled\n"),
        ],
    );
    let mut station = Session::new(address, BAND_2GHZ, Cipher::Hardware);
    let mut assembler = Assembler::new();
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        let now = milliseconds();
        let deadline = [station.deadline(), driver.radio.deadline()]
            .into_iter()
            .flatten()
            .min();
        let timeout = deadline.map_or(WAIT_TIMEOUT_NONE, |deadline| {
            i64::try_from(deadline.saturating_sub(now)).unwrap_or(i64::MAX)
        });
        let mut events = [WaitEvent::empty(); 8];
        if !driver
            .radio
            .wmi
            .transport()
            .interface()
            .wait_events(&mut events, timeout)
        {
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
                    let usb = driver.radio.wmi.transport().interface();
                    usb.watch(endpoint, WIFI_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    usb.watch(endpoint, WIFI_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
                    ports.open_wifi(endpoint, address);
                }
                Some(ServiceInput::NicSession(endpoint)) => {
                    let usb = driver.radio.wmi.transport().interface();
                    usb.watch(endpoint, NIC_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    usb.watch(endpoint, NIC_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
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
        let polled = driver
            .radio
            .poll(|reception| station.receive(&mut ports, &Received::from(reception)));
        match polled {
            Ok(poll) if !poll.fatal => {}
            _ => break,
        }
        let now = milliseconds();
        driver.now = now;
        ports.serve_stack(&mut assembler, &mut station, &mut driver, now);
        ports.serve_nic(&mut station, &mut driver);
        station.tick(&mut driver, &mut ports, now);
        if driver.radio.tick(now).is_err() {
            break;
        }
    }
    let _ = driver.radio.unbind();
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
