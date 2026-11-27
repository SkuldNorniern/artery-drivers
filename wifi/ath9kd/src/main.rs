#![no_main]
#![no_std]

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::{CapabilityHandle, WAIT_TIMEOUT_NONE};
use artery_panic as _;
use artery_program::line::{Part, write};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit, granted, kernel as machine, require};
use artery_syscall::heap::Allocator;
use ath9kd::bringup;
use ath9kd::channel::Channel;
use ath9kd::hardware::Usb;
use ath9kd::radio::Radio;
use ath9kd::service_blob;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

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

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let Some(interface) = granted(&mut kernel, CAPABILITY_USB_INTERFACE) else {
        fail(&mut kernel, console, b"usb", b"no interface grant");
    };
    let connector = require(&mut kernel, CONNECTOR);
    let Some(session) = service_blob::open_session(&mut kernel, &connector) else {
        fail(&mut kernel, console, b"firmware", b"no session");
    };
    let request = Request {
        chip: CHIP,
        role: ROLE,
        version: VERSION,
    };
    let image = match service_blob::fetch(&mut kernel, &session, &request) {
        Ok(image) => image,
        Err(why) => fail(&mut kernel, console, b"firmware", why),
    };
    let Some(usb) = Usb::new(interface) else {
        fail(&mut kernel, console, b"usb", b"bulk memory refused");
    };
    let (wmi, version, endpoints) = match bringup::start(usb, image) {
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
    write(
        &mut kernel,
        console,
        &[
            Part::Text(b"ath9kd: tuned channel "),
            Part::Number(u32::from(first.number())),
            Part::Text(b", calibrated, receive enabled\n"),
        ],
    );
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        if !service_blob::wait_readable(&mut kernel, &control, WAIT_TIMEOUT_NONE) {
            break;
        }
        if let Some(ServiceInput::Stop) = receive_service_input(&mut kernel, &control) {
            break;
        }
    }
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
