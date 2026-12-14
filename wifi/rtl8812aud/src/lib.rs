#![cfg_attr(not(test), no_std)]

pub mod baseband;
pub mod efuse;
pub mod firmware;
pub mod h2c;
pub mod mac;
pub mod phy;
pub mod power;
pub mod probe;
pub mod tables;

#[cfg(test)]
mod fake;

use crate::probe::{Error, Probe, probe};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TIMEOUT_NONE, WAIT_TRIGGER_LEVEL,
    WaitEvent, WaitRegistration,
};
#[cfg(target_os = "artery")]
use artery_panic as _;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel as machine, require};
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;
use rtlusb::bus::Registers;
use softmac::blob::{fetch, open_session};
use usbgrant::interface::Interface;

#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const REGION_BYTES: usize = 4096;
const CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};
const CHIP: &[u8] = b"rtl8812a";
const ROLE: &[u8] = b"nic";
const VERSION: &[u8] = b"52.14";
const FIRMWARE_VERSION: (u16, u8) = (52, 14);

fn say(kernel: &mut Kernel, console: CapabilityHandle, parts: &[Part<'_>]) {
    write(kernel, console, parts);
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, what: &[u8], why: &[u8]) -> ! {
    say(
        kernel,
        console,
        &[
            Part::Text(b"rtl8812aud: "),
            Part::Text(what),
            Part::Text(b": "),
            Part::Text(why),
            Part::Text(b"\n"),
        ],
    );
    exit(kernel, 1)
}

fn report(kernel: &mut Kernel, console: CapabilityHandle, probed: &Probe) {
    let pipes = probed.pipes;
    say(
        kernel,
        console,
        &[
            Part::Text(b"rtl8812aud: bulk in "),
            Part::Number(pipes.inbound_count() as u32),
            Part::Text(b" out "),
            Part::Number(pipes.outbound_count() as u32),
            Part::Text(b"\n"),
            Part::Text(b"rtl8812aud: sys_cfg "),
            Part::Number(probed.sys_cfg),
            Part::Text(b"\n"),
        ],
    );
}

fn hold(kernel: &mut Kernel, control: &CapabilityHandle) {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        return;
    }
    let registration = WaitRegistration {
        wait,
        subject: *control,
        key: 1,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_CHANNEL_READABLE,
    };
    if kernel.wait_register(&registration).status == 0 {
        let mut events = [WaitEvent::empty(); 2];
        let _ = kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE);
    }
}

pub fn run() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let interface = require(&mut kernel, CAPABILITY_USB_INTERFACE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let connector = require(&mut kernel, CONNECTOR);
    let usb = match Interface::open(machine(), interface, REGION_BYTES) {
        Ok(usb) => usb,
        Err(error) => fail(&mut kernel, console, b"usb", error.reason()),
    };
    let mut registers = Registers::new(usb);
    let probed = probe(&mut registers);
    match probed {
        Ok(probed) => report(&mut kernel, console, &probed),
        Err(Error::Transfer) => fail(&mut kernel, console, b"probe", b"a control transfer failed"),
        Err(Error::Descriptor(_)) => fail(
            &mut kernel,
            console,
            b"probe",
            b"configuration descriptor not usable",
        ),
    }
    let Some(session) = open_session(&mut kernel, &connector) else {
        fail(&mut kernel, console, b"firmware", b"no session");
    };
    let image = match fetch(
        &mut kernel,
        &session,
        &Request {
            chip: CHIP,
            role: ROLE,
            version: VERSION,
        },
    ) {
        Ok(image) => image,
        Err(why) => fail(&mut kernel, console, b"firmware", why),
    };
    if firmware::header_version(image) != Some(FIRMWARE_VERSION) {
        fail(&mut kernel, console, b"firmware", b"header version differs");
    }
    if power::prepare(&mut registers).is_err() || power::card_enable(&mut registers).is_err() {
        fail(&mut kernel, console, b"power", b"card did not enable");
    }
    if mac::link_table_init(&mut registers, mac::fifo().boundary).is_err()
        || mac::drop_data_on_full(&mut registers).is_err()
    {
        fail(&mut kernel, console, b"mac", b"link table not initialised");
    }
    let loaded = firmware::download(&mut registers, image);
    if loaded.is_err() {
        fail(&mut kernel, console, b"firmware", b"download refused");
    }
    say(
        &mut kernel,
        console,
        &[Part::Text(b"rtl8812aud: firmware running\n")],
    );
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        hold(&mut kernel, &control);
        if let Some(ServiceInput::Stop) = receive_service_input(&mut kernel, &control) {
            break;
        }
    }
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
