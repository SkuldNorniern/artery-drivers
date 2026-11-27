#![no_main]
#![no_std]

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::errno as abi_errno;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::usb::{
    CAPABILITY_USB_INTERFACE, TRANSFER_BULK, TRANSFER_CONTROL, TRANSFER_INTERRUPT,
    endpoint_argument,
};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_SOURCE_USB_TRANSFER, WAIT_TIMEOUT_NONE,
    WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_panic as _;
use artery_program::line::Line;
use artery_program::{Kernel, exit, granted, kernel as machine, require};
use artery_syscall::heap::Allocator;
use btusbd::identify::identify;
use btusbd::link::Link;
use btusbd::transport::{Fault, Transport};
use btusbd::vendor::Vendor;
use controlport::channel::send_service;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const EVENTS: u8 = 0x81;
const ACL_IN: u8 = 0x82;
const ACL_OUT: u8 = 0x02;
const CONTROL_OUT_CLASS_INTERFACE: u8 = 0x20;
const BIND_ATTEMPTS: u32 = 600;
const BIND_RETRY_MS: u64 = 100;
const TRANSFER_TIMEOUT_MS: i64 = 5_000;

struct Usb<'a> {
    kernel: &'a mut Kernel,
    interface: CapabilityHandle,
}

impl Usb<'_> {
    fn submit(
        &mut self,
        endpoint: u8,
        transfer: u8,
        buffer: &[u8],
        setup: u64,
    ) -> Result<(), Fault> {
        let argument = endpoint_argument(endpoint, transfer);
        for _ in 0..BIND_ATTEMPTS {
            let errno = self
                .kernel
                .usb_submit(&self.interface, argument, buffer, setup)
                .errno;
            if errno == 0 {
                return Ok(());
            }
            if errno != abi_errno::EBADF {
                return Err(Fault::Disconnected);
            }
            let _ = self.kernel.wait_ms(BIND_RETRY_MS);
        }
        Err(Fault::Disconnected)
    }

    fn complete(&mut self, endpoint: u8, transfer: u8, out: &mut [u8]) -> Result<usize, Fault> {
        let mut wait = CapabilityHandle::empty();
        if self.kernel.wait_create(&mut wait).errno != 0 {
            return Err(Fault::Disconnected);
        }
        let registration = WaitRegistration {
            wait,
            subject: self.interface,
            key: 1,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_USB_TRANSFER,
        };
        let mut events = [WaitEvent::empty(); 2];
        let registered = self.kernel.wait_register(&registration).errno;
        let waited = if registered == 0 {
            self.kernel
                .wait(&wait, &mut events, TRANSFER_TIMEOUT_MS)
                .errno
        } else {
            registered
        };
        let _ = self.kernel.wait_close(&wait);
        match waited {
            0 => {}
            abi_errno::ETIMEDOUT => return Err(Fault::Timeout),
            _ => return Err(Fault::Disconnected),
        }
        let argument = endpoint_argument(endpoint, transfer);
        let collected = self.kernel.usb_collect(&self.interface, argument, out);
        if collected.errno != 0 {
            return Err(Fault::Stalled);
        }
        Ok(collected.result as usize)
    }
}

impl Transport for Usb<'_> {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let [low, high] = (packet.len() as u16).to_le_bytes();
        let setup = u64::from_le_bytes([CONTROL_OUT_CLASS_INTERFACE, 0, 0, 0, 0, 0, low, high]);
        self.submit(0, TRANSFER_CONTROL, packet, setup)?;
        self.complete(0, TRANSFER_CONTROL, &mut []).map(|_| ())
    }

    fn receive_event(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.submit(EVENTS, TRANSFER_INTERRUPT, out, 0)?;
        self.complete(EVENTS, TRANSFER_INTERRUPT, out)
    }

    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault> {
        self.submit(ACL_OUT, TRANSFER_BULK, packet, 0)?;
        self.complete(ACL_OUT, TRANSFER_BULK, &mut []).map(|_| ())
    }

    fn receive_acl(&mut self, out: &mut [u8]) -> Result<usize, Fault> {
        self.submit(ACL_IN, TRANSFER_BULK, out, 0)?;
        self.complete(ACL_IN, TRANSFER_BULK, out)
    }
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

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let Some(interface) = granted(&mut kernel, CAPABILITY_USB_INTERFACE) else {
        say(&mut kernel, console, |line| {
            line.text(b"no usb interface grant");
        });
        exit(&mut kernel, 1)
    };
    let identity = {
        let mut link = Link::new(Usb {
            kernel: &mut kernel,
            interface,
        });
        identify(&mut link)
    };
    let identity = match identity {
        Ok(identity) => identity,
        Err(_) => {
            say(&mut kernel, console, |line| {
                line.text(b"controller identification failed");
            });
            exit(&mut kernel, 1)
        }
    };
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
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    hold(&mut kernel, &control);
    exit(&mut kernel, 0)
}
