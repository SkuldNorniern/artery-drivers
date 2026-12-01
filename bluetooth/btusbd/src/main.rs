#![no_main]
#![no_std]

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::usb::CAPABILITY_USB_INTERFACE;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TIMEOUT_NONE, WAIT_TRIGGER_LEVEL,
    WaitEvent, WaitRegistration,
};
use artery_panic as _;
use artery_program::line::Line;
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit, granted, kernel as machine, require};
use artery_syscall::heap::Allocator;
use btusbd::broadcom;
use btusbd::identify::identify;
use btusbd::intel::{self, Images, Outcome};
use btusbd::link::Link;
use btusbd::session;
use btusbd::transport::{Fault, Transport};
use btusbd::vendor::{IntelIdentity, Vendor};
use controlport::channel::send_service;
use firmwareport::client;
use firmwareport::message::Request;
use usbgrant::bus::{Control, Pipe, Pipes, setup};
use usbgrant::interface::Interface;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const EVENTS: u8 = 0x81;
const ACL_IN: u8 = 0x82;
const ACL_OUT: u8 = 0x02;
const CONTROL_OUT_CLASS_INTERFACE: u8 = 0x20;
const COMMAND_BYTES: usize = 4 + u8::MAX as usize;
const REGION_BYTES: usize = 4096;

struct Usb {
    interface: Interface,
}

impl Transport for Usb {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let request = setup(CONTROL_OUT_CLASS_INTERFACE, 0, 0, 0, packet.len() as u16);
        let mut buffer = [0u8; COMMAND_BYTES];
        let copy = buffer.get_mut(..packet.len()).ok_or(Fault::Stalled)?;
        copy.copy_from_slice(packet);
        self.interface.control(request, copy).map(drop)
    }

    fn receive_event(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        self.interface
            .receive(Pipe::interrupt(EVENTS), out, timeout_ms)
    }

    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault> {
        self.interface.send(Pipe::bulk(ACL_OUT), packet)
    }

    fn receive_acl(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        self.interface.receive(Pipe::bulk(ACL_IN), out, timeout_ms)
    }

    fn pause(&mut self, milliseconds: u32) {
        self.interface.pause(milliseconds.saturating_mul(1000));
    }

    fn now_ms(&mut self) -> u64 {
        millis()
    }
}

fn millis() -> u64 {
    monotonic_ns().unwrap_or(0) / 1_000_000
}

fn elapsed(started: u64) -> u32 {
    u32::try_from(millis().saturating_sub(started)).unwrap_or(u32::MAX)
}

fn say(kernel: &mut Kernel, console: CapabilityHandle, build: impl FnOnce(&mut Line)) {
    let mut line = Line::new();
    line.text(b"btusbd: ");
    build(&mut line);
    line.text(b"\n");
    let _ = line.write(kernel, console);
}

fn hold(kernel: &mut Kernel, control: &CapabilityHandle) {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).errno != 0 {
        return;
    }
    let registration = WaitRegistration {
        wait,
        subject: *control,
        key: 1,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_CHANNEL_READABLE,
    };
    if kernel.wait_register(&registration).errno == 0 {
        let mut events = [WaitEvent::empty(); 2];
        let _ = kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE);
    }
}

fn firmware_session(kernel: &mut Kernel, console: CapabilityHandle) -> Option<CapabilityHandle> {
    let Some(connector) =
        capability_service_connector(1).and_then(|capability| granted(kernel, capability))
    else {
        session::step(kernel, console, "request", "no firmware connector");
        return None;
    };
    let session = client::open_session(kernel, &connector);
    if session.is_none() {
        session::step(kernel, console, "request", "firmware service unavailable");
    }
    session
}

fn intel_bring_up(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    link: &mut Link<Usb>,
    version: &IntelIdentity,
) -> bool {
    let name = intel::firmware_name(version);
    let started = millis();
    let Some(firmware) = firmware_session(kernel, console) else {
        session::intel_step(
            kernel,
            console,
            "fetch",
            Outcome::Error.as_str(),
            elapsed(started),
        );
        return false;
    };
    let fetched = fetch_intel_images(kernel, &firmware, name.as_bytes());
    let outcome = if fetched.is_ok() {
        Outcome::Ok
    } else {
        Outcome::Error
    };
    session::intel_step(kernel, console, "fetch", outcome.as_str(), elapsed(started));
    let Ok(images) = fetched else {
        return false;
    };
    intel::load(link, images, &mut |step, outcome, ms| {
        session::intel_step(kernel, console, step, outcome.as_str(), ms);
    })
}

fn fetch_intel_images(
    kernel: &mut Kernel,
    session: &CapabilityHandle,
    chip: &[u8],
) -> Result<Images<'static>, &'static str> {
    let firmware = client::fetch(
        kernel,
        session,
        &Request {
            chip,
            role: intel::ROLE_FIRMWARE,
            version: intel::PACKAGE_VERSION,
        },
    )?;
    let ddc = client::fetch(
        kernel,
        session,
        &Request {
            chip,
            role: intel::ROLE_DDC,
            version: intel::PACKAGE_VERSION,
        },
    )?;
    Ok(Images { firmware, ddc })
}

fn broadcom_bring_up(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    link: &mut Link<Usb>,
    subversion: u16,
) -> bool {
    let chip = match broadcom::chip_id(link) {
        Ok(chip) => {
            session::step(kernel, console, "verbose", "ok");
            chip
        }
        Err(error) => {
            session::step(kernel, console, "verbose", error.reason());
            return false;
        }
    };
    let (name, version) = broadcom::firmware_name(chip, subversion);
    let request = Request {
        chip: &name,
        role: b"patch",
        version: &version,
    };
    let Some(firmware) = firmware_session(kernel, console) else {
        return false;
    };
    let image = match client::fetch(kernel, &firmware, &request) {
        Ok(image) => image,
        Err(reason) => {
            session::step(kernel, console, "request", reason);
            return false;
        }
    };
    session::step(kernel, console, "request", "ok");
    broadcom::setup(link, image, &mut |name, outcome| {
        session::step(kernel, console, name, outcome);
    })
}

fn main() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let Some(interface) = granted(&mut kernel, CAPABILITY_USB_INTERFACE) else {
        say(&mut kernel, console, |line| {
            line.text(b"no usb interface grant");
        });
        exit(&mut kernel, 1)
    };
    let Some(interface) = Interface::open(machine(), interface, REGION_BYTES) else {
        say(&mut kernel, console, |line| {
            line.text(b"usb transfer memory refused");
        });
        exit(&mut kernel, 1)
    };
    let mut link = Link::new(Usb { interface });
    let started = millis();
    let identity = identify(&mut link);
    let identity = match identity {
        Ok(identity) => identity,
        Err(_) => {
            say(&mut kernel, console, |line| {
                line.text(b"controller identification failed");
            });
            exit(&mut kernel, 1)
        }
    };
    if identity.vendor == Some(Vendor::Intel) {
        session::intel_step(
            &mut kernel,
            console,
            "version",
            Outcome::Ok.as_str(),
            elapsed(started),
        );
    }
    say(&mut kernel, console, |line| {
        line.text(b"controller hci ")
            .number(u32::from(identity.local.hci_version))
            .text(b" company ")
            .number(u32::from(identity.local.company))
            .text(b" vendor ")
            .text(match identity.vendor {
                Some(Vendor::Intel) => &b"intel"[..],
                Some(Vendor::Broadcom) => &b"broadcom"[..],
                None => &b"unknown"[..],
            });
    });
    match identity.vendor {
        Some(Vendor::Broadcom) => {
            if broadcom_bring_up(
                &mut kernel,
                console,
                &mut link,
                identity.local.lmp_subversion,
            ) {
                say(&mut kernel, console, |line| {
                    line.text(b"controller broadcom ready");
                });
                let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
                session::run(&mut kernel, console, control, link.into_transport());
            }
        }
        Some(Vendor::Intel) => match identity.intel {
            Some(version) => {
                if intel_bring_up(&mut kernel, console, &mut link, &version) {
                    say(&mut kernel, console, |line| {
                        line.text(b"controller intel ready");
                    });
                    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
                    session::run(&mut kernel, console, control, link.into_transport());
                }
            }
            None => say(&mut kernel, console, |line| {
                line.text(b"controller version missing");
            }),
        },
        None => say(&mut kernel, console, |line| {
            line.text(b"controller vendor not supported");
        }),
    }
    hold(&mut kernel, &control);
    exit(&mut kernel, 0)
}

artery_program::entry!(main);
