#![no_main]
#![no_std]

use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::pci::CAPABILITY_PCI_FUNCTION;
use artery_abi::service::{
    CAPABILITY_SERVICE_CONTROL, ServiceMessage, capability_service_connector,
};
use artery_abi::wait::{CapabilityHandle, WAIT_TIMEOUT_NONE};
use artery_program::{Kernel, exit, kernel as machine, require};
use artery_syscall::heap::Allocator;
use controlport::channel::{ServiceInput, receive_service_input, send_service};
use firmwareport::message::Request;
use iwxd::firmware::pnvm::Pnvm;
use iwxd::firmware::ucode::Ucode;
use iwxd::hardware::{self, Ax210};
use iwxd::pcie::boot::{self, Running};
use iwxd::pcie::dma::Arena;
use iwxd::pcie::nic;
use iwxd::service_blob;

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

fn fail(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], reason: &[u8]) -> ! {
    hardware::line(kernel, console, step, reason);
    exit(kernel, STAYS_DOWN)
}

fn bring_up(hw: &mut Ax210, console: CapabilityHandle, ucode: &Ucode<'_>, pnvm: &[u8]) -> Running {
    let mut arena = Arena::new(DMA_BYTES);
    let mut running = match boot::start(hw, &mut arena, ucode) {
        Ok(running) => running,
        Err(_) => {
            let _ = nic::power_down(hw);
            exit(&mut machine(), STAYS_DOWN)
        }
    };
    if running.needs_pnvm() {
        let Ok(image) = Pnvm::parse(pnvm, running.pnvm_target()) else {
            let _ = running.stop(hw);
            fail(&mut machine(), console, b"pnvm", b"image invalid");
        };
        if running.load_pnvm(hw, &mut arena, ucode, &image).is_err() {
            let _ = running.stop(hw);
            exit(&mut machine(), STAYS_DOWN)
        }
    }
    running
}

fn main() -> ! {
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
    let running = bring_up(&mut hw, console, &ucode, pnvm_bytes);
    let mut kernel = machine();
    hardware::line(&mut kernel, console, b"ready", b"ok");
    let _ = send_service(&mut kernel, &control, &ServiceMessage::ready());
    loop {
        if !service_blob::wait_readable(&mut kernel, &control, WAIT_TIMEOUT_NONE) {
            break;
        }
        if let Some(ServiceInput::Stop) = receive_service_input(&mut kernel, &control) {
            break;
        }
    }
    let _ = running.stop(&mut hw);
    let _ = send_service(&mut kernel, &control, &ServiceMessage::stopping());
    exit(&mut kernel, 0)
}

artery_program::entry!(main);
