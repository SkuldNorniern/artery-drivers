#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

extern crate alloc;

pub mod firmware;
pub mod hardware;
pub mod pcie;
pub mod service_blob;
pub mod station;

#[cfg(test)]
mod synthetic;

#[cfg(test)]
mod fake;

use crate::firmware::pnvm::Pnvm;
use crate::firmware::ucode::Ucode;
use crate::hardware::{Ax210, INTERRUPT_KEY};
use crate::pcie::boot::{self, Running};
use crate::pcie::command::Host;
use crate::pcie::dma::Arena;
use crate::station::air::Driver;
use crate::station::radio::{Firmware, Radio};
use crate::station::receive::Event as RadioEvent;
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::pci::CAPABILITY_PCI_FUNCTION;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_PEER_CLOSED, WAIT_SOURCE_CHANNEL_READABLE,
    WAIT_STATUS_READY, WAIT_TIMEOUT_NONE, WaitEvent,
};
use artery_program::time::monotonic_ns;
use artery_program::{Kernel, exit, kernel as machine, require};
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;
use softmac::cipher::Cipher;
use softmac::link::BAND_DUAL;
use softmac::ports::Ports;
use softmac::session::{Session, Sink};
use wifiport::assembler::Assembler;
use wifiport::message::{Event, Message};

#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};
const CHIP: &[u8] = b"ty-a0-gf-a0";
const VERSION: &[u8] = b"77";
const DMA_BYTES: u32 = 16 << 20;
const STAYS_DOWN: i32 = 0;
const CONTROL_KEY: u64 = 2;
const CONTROL_CLOSED_KEY: u64 = 3;
const WIFI_KEY: u64 = 4;
const WIFI_CLOSED_KEY: u64 = 5;
const NIC_KEY: u64 = 6;
const NIC_CLOSED_KEY: u64 = 7;
const EVENTS: usize = 8;

fn fail(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], reason: &[u8]) -> ! {
    hardware::line(kernel, console, step, reason);
    exit(kernel, STAYS_DOWN)
}

fn milliseconds() -> u64 {
    monotonic_ns().map_or(0, |nanos| nanos / 1_000_000)
}

fn bring_up(
    hw: &mut Ax210,
    console: CapabilityHandle,
    arena: &mut Arena,
    ucode: &Ucode<'_>,
    pnvm: &[u8],
) -> Running {
    let mut running = match boot::start(hw, arena, ucode) {
        Ok(running) => running,
        Err(_) => exit(&mut machine(), STAYS_DOWN),
    };
    if running.needs_pnvm() {
        let Ok(image) = Pnvm::parse(pnvm, running.pnvm_target()) else {
            let _ = running.stop(hw);
            fail(&mut machine(), console, b"pnvm", b"image invalid");
        };
        if running.load_pnvm(hw, arena, ucode, &image).is_err() {
            let _ = running.stop(hw);
            exit(&mut machine(), STAYS_DOWN)
        }
    }
    running
}

pub fn run() -> ! {
    let mut kernel = machine();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let function = require(&mut kernel, CAPABILITY_PCI_FUNCTION);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    let connector = require(&mut kernel, CONNECTOR);
    let Some(session) = service_blob::open_session(&mut kernel, &connector) else {
        fail(&mut kernel, console, b"firmware-session", b"no session");
    };
    let mut ask = |role: &'static [u8]| {
        service_blob::fetch(
            &mut kernel,
            &session,
            &Request {
                chip: CHIP,
                role,
                version: VERSION,
            },
        )
    };
    let ucode_bytes = match ask(b"ucode") {
        Ok(bytes) => bytes,
        Err(why) => fail(&mut machine(), console, b"firmware-ucode", why),
    };
    let Ok(ucode) = Ucode::parse(ucode_bytes) else {
        fail(
            &mut machine(),
            console,
            b"firmware-ucode",
            b"container invalid",
        );
    };
    let pnvm_bytes = match ask(b"pnvm") {
        Ok(bytes) => bytes,
        Err(why) => fail(&mut machine(), console, b"firmware-pnvm", why),
    };
    let Some(mut hw) = Ax210::open(machine(), function, console) else {
        exit(&mut machine(), STAYS_DOWN)
    };
    let mut arena = Arena::new(DMA_BYTES);
    let running = bring_up(&mut hw, console, &mut arena, &ucode, pnvm_bytes);
    let mut kernel = machine();
    hardware::line(&mut kernel, console, b"ready", b"ok");
    let firmware = Firmware::of(&ucode);
    let Ok(mut radio) = Radio::start(&mut hw, Host::new(running), &mut arena, firmware) else {
        let _ = boot::halt(&mut hw);
        exit(&mut kernel, STAYS_DOWN)
    };
    let address = radio.address();
    let Some(mut ports) = Ports::new(machine()) else {
        let _ = boot::halt(&mut hw);
        fail(&mut kernel, console, b"ports", b"packet pool did not map");
    };
    if !(hw.watch(control, CONTROL_KEY, WAIT_SOURCE_CHANNEL_READABLE)
        && hw.watch(control, CONTROL_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED))
    {
        let _ = boot::halt(&mut hw);
        fail(&mut kernel, console, b"wait", b"control not watched");
    }
    let mut station = Session::new(address, BAND_DUAL, Cipher::Firmware);
    let mut assembler = Assembler::new();
    let mut carrier = false;
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    'serve: loop {
        let now = milliseconds();
        let timeout = radio.deadline_us().map_or(WAIT_TIMEOUT_NONE, |deadline| {
            i64::try_from((deadline / 1000).saturating_sub(now)).unwrap_or(i64::MAX)
        });
        let mut events = [WaitEvent::empty(); EVENTS];
        if !hw.wait_events(&mut events, timeout) {
            break;
        }
        let ready = |key: u64| {
            events
                .iter()
                .any(|event| event.key == key && event.status == WAIT_STATUS_READY)
        };
        if ready(CONTROL_CLOSED_KEY)
            || (ready(INTERRUPT_KEY) && radio.acknowledge(&mut hw).is_err())
        {
            break;
        }
        if ready(CONTROL_KEY) {
            match receive_service_input(&mut kernel, &control) {
                Some(ServiceInput::Stop) => break,
                Some(ServiceInput::Session(endpoint)) => {
                    hw.watch(endpoint, WIFI_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    hw.watch(endpoint, WIFI_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
                    ports.open_wifi(endpoint, address);
                }
                Some(ServiceInput::NicSession(endpoint)) => {
                    hw.watch(endpoint, NIC_KEY, WAIT_SOURCE_CHANNEL_READABLE);
                    hw.watch(endpoint, NIC_CLOSED_KEY, WAIT_SOURCE_CHANNEL_PEER_CLOSED);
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
        let polled = radio.poll(&mut hw, &mut |event| match event {
            RadioEvent::Frame(received) => station.receive(&mut ports, &received),
            RadioEvent::ScanDone { completed } => {
                station.offloaded_scan_done(&mut ports, completed);
            }
            RadioEvent::BeaconLoss => ports.stack(&Message::Event(Event::BeaconLoss)),
        });
        if polled.is_err() {
            break 'serve;
        }
        let now = milliseconds();
        let mut air = Driver {
            hw: &mut hw,
            radio: &mut radio,
        };
        ports.serve_stack(&mut assembler, &mut station, &mut air, now);
        ports.serve_nic(&mut station, &mut air);
        if station.carrier() != carrier {
            carrier = station.carrier();
            hardware::line(
                &mut kernel,
                console,
                b"link",
                if carrier { b"up" } else { b"down" },
            );
        }
    }
    radio.unbind(&mut hw);
    let _ = boot::halt(&mut hw);
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}
