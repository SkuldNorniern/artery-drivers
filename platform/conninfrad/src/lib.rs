#![cfg_attr(not(test), no_std)]

extern crate alloc;

#[cfg(target_os = "artery")]
use artery_panic as _;
#[cfg(target_os = "artery")]
use artery_syscall::heap::Allocator;

pub mod hardware;
pub mod holds;
pub mod lend;
pub mod power;

#[cfg(target_os = "artery")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

use crate::hardware::Unproven;
use crate::holds::Holds;
use crate::power::{Failed, Fault, power_down, power_on};
use artery_abi::capability::CAPABILITY_DT_REGION_1;
use artery_abi::channel::{
    CHANNEL_MAX_MESSAGE_BYTES, CHANNEL_MAX_MESSAGE_HANDLES, ChannelRecvHeader, ChannelRecvResult,
    ChannelSendHeader,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::{CAPABILITY_SERVICE_CONTROL, ServiceMessage};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_PEER_CLOSED, WAIT_SOURCE_CHANNEL_READABLE,
    WAIT_STATUS_READY, WAIT_TIMEOUT_NONE, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use conninfraproto::{
    REPLY_BYTES, Reply, Request, Slice, Status, Step, decode_request, encode_reply,
};
use controlport::channel::{ServiceInput, receive_service_input, send_service};

/// Exit status when the endpoint cannot wait for a request.
const EXIT_NO_WAIT: i32 = 21;
const CONTROL_KEY: u64 = 1;
const CONTROL_CLOSED_KEY: u64 = 2;
/// Session keys: session `id` waits on `SESSION_BASE + 2 * id` for requests and on the next key for
/// its close. Ids are never reused, so a key names one session for the life of the process.
const SESSION_BASE: u64 = 3;
const EVENTS: usize = 8;

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let control = require(&mut kernel, CAPABILITY_SERVICE_CONTROL);
    if !send_service(&mut kernel, &control, &ServiceMessage::ready()) {
        exit(&mut kernel, EXIT_NO_WAIT);
    }
    write(
        &mut kernel,
        console,
        &[Part::Text(b"conninfrad: serving\n")],
    );
    serve(&mut kernel, console, &control)
}

fn status_of(fault: Fault) -> Status {
    match fault {
        Fault::Unproven(_) => Status::Unproven,
        Fault::Timeout => Status::Timeout,
        Fault::Bus => Status::Bus,
    }
}

/// Logs a failed step with the outcome and, for an unproven step, the gap that blocks it.
fn log_failure(kernel: &mut Kernel, console: CapabilityHandle, failed: Failed) {
    let (outcome, gap): (&[u8], &str) = match failed.fault {
        Fault::Unproven(gap) => (b"refused", gap),
        Fault::Timeout => (b"timeout", ""),
        Fault::Bus => (b"bus", ""),
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"conninfrad: step="),
            Part::Text(failed.step.name().as_bytes()),
            Part::Text(b" outcome="),
            Part::Text(outcome),
            Part::Text(b" gap="),
            Part::Text(gap.as_bytes()),
            Part::Text(b"\n"),
        ],
    );
}

/// Applies one request from session `id` and returns the reply. The block is powered by the first
/// holder and released after the last one.
fn handle(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    holds: &mut Holds,
    request: Request,
    id: u64,
) -> Reply {
    let ok = Reply {
        status: Status::Ok,
        step: None,
    };
    match request {
        Request::PowerUp => match holds.hold(id) {
            Err(_) => Reply {
                status: Status::Refused,
                step: None,
            },
            Ok(false) => ok,
            Ok(true) => match power_on(&mut Unproven) {
                Ok(()) => ok,
                Err(failed) => {
                    // The steps that completed are already reverted by `power_on`. The session's
                    // hold is dropped so the table does not record a block that is not powered.
                    let _ = holds.release(id);
                    log_failure(kernel, console, failed);
                    Reply {
                        status: status_of(failed.fault),
                        step: Some(failed.step),
                    }
                }
            },
        },
        Request::Lend(slice) => lend(kernel, console, holds, id, slice),
        Request::PowerDown => {
            if holds.release(id) {
                power_down(&mut Unproven);
            }
            ok
        }
    }
}

/// Lends a slice of the EMI to session `id`. The slice's span and the EMI region are checked first.
/// The child capability is derived from the region before the lend is recorded, so a refused record
/// leaves no lend behind.
fn lend(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    holds: &mut Holds,
    id: u64,
    slice: Slice,
) -> Reply {
    let refused = |kernel: &mut Kernel, gap: &str, status: Status| {
        write(
            kernel,
            console,
            &[
                Part::Text(b"conninfrad: step=lend outcome=refused gap="),
                Part::Text(gap.as_bytes()),
                Part::Text(b"\n"),
            ],
        );
        Reply {
            status,
            step: Some(Step::Lend),
        }
    };
    let (region, span) = match (hardware::EMI_REGION, hardware::slice_span(slice)) {
        (Ok(region), Ok(span)) => (region, span),
        (Err(gap), _) | (_, Err(gap)) => return refused(kernel, gap, Status::Unproven),
    };
    if let Err(gap) = hardware::derive(span) {
        return refused(kernel, gap, Status::Unproven);
    }
    match holds.lend(id, slice, span, region) {
        Ok(()) => Reply {
            status: Status::Ok,
            step: None,
        },
        Err(_) => refused(kernel, "lend-record", Status::Refused),
    }
}

fn register(
    kernel: &mut Kernel,
    wait: &CapabilityHandle,
    subject: CapabilityHandle,
    key: u64,
    source: u32,
) -> bool {
    let registration = WaitRegistration {
        wait: *wait,
        subject,
        key,
        trigger: WAIT_TRIGGER_LEVEL,
        source,
    };
    kernel.wait_register(&registration).status == 0
}

fn serve(kernel: &mut Kernel, console: CapabilityHandle, control: &CapabilityHandle) -> ! {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        exit(kernel, EXIT_NO_WAIT);
    }
    if !register(
        kernel,
        &wait,
        *control,
        CONTROL_KEY,
        WAIT_SOURCE_CHANNEL_READABLE,
    ) || !register(
        kernel,
        &wait,
        *control,
        CONTROL_CLOSED_KEY,
        WAIT_SOURCE_CHANNEL_PEER_CLOSED,
    ) {
        exit(kernel, EXIT_NO_WAIT);
    }
    let mut holds = Holds::new();
    let mut events = [WaitEvent::empty(); EVENTS];
    loop {
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            exit(kernel, EXIT_NO_WAIT);
        }
        for event in events
            .iter()
            .filter(|event| event.status == WAIT_STATUS_READY)
        {
            match event.key {
                CONTROL_KEY => {
                    if let Some(ServiceInput::Session(endpoint)) =
                        receive_service_input(kernel, control)
                    {
                        open_session(kernel, console, &wait, &mut holds, endpoint);
                    }
                }
                CONTROL_CLOSED_KEY => exit(kernel, 0),
                key if key >= SESSION_BASE => {
                    let id = (key - SESSION_BASE) / 2;
                    if (key - SESSION_BASE).is_multiple_of(2) {
                        answer(kernel, console, &mut holds, id);
                    } else {
                        close_session(kernel, &wait, &mut holds, id);
                    }
                }
                _ => {}
            }
        }
    }
}

fn open_session(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    wait: &CapabilityHandle,
    holds: &mut Holds,
    endpoint: CapabilityHandle,
) {
    let Ok(id) = holds.open(endpoint) else {
        let _ = kernel.channel_close(&endpoint);
        write(
            kernel,
            console,
            &[Part::Text(b"conninfrad: session refused, no memory\n")],
        );
        return;
    };
    let readable = SESSION_BASE + 2 * id;
    let closed = readable + 1;
    if !register(
        kernel,
        wait,
        endpoint,
        readable,
        WAIT_SOURCE_CHANNEL_READABLE,
    ) || !register(
        kernel,
        wait,
        endpoint,
        closed,
        WAIT_SOURCE_CHANNEL_PEER_CLOSED,
    ) {
        close_session(kernel, wait, holds, id);
    }
}

/// Reads one request on session `id` and sends its reply.
fn answer(kernel: &mut Kernel, console: CapabilityHandle, holds: &mut Holds, id: u64) {
    let Some(endpoint) = holds.endpoint(id) else {
        return;
    };
    let mut payload = [0u8; CHANNEL_MAX_MESSAGE_BYTES];
    let mut handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    let header = ChannelRecvHeader {
        channel: endpoint,
        payload_cap: payload.len() as u32,
        handle_cap: handles.len() as u32,
    };
    let mut result = ChannelRecvResult::empty();
    if kernel
        .channel_recv(&header, &mut payload, &mut handles, &mut result)
        .status
        != 0
    {
        return;
    }
    let length = (result.bytes as usize).min(payload.len());
    let reply = match decode_request(&payload[..length]) {
        Some(request) => handle(kernel, console, holds, request, id),
        None => Reply {
            status: Status::Refused,
            step: None,
        },
    };
    let mut wire = [0u8; REPLY_BYTES];
    let Some(size) = encode_reply(&reply, &mut wire) else {
        return;
    };
    let send = ChannelSendHeader {
        channel: endpoint,
        key: 0,
        payload_len: size as u32,
        handle_count: 0,
    };
    let no_handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    let _ = kernel.channel_send(&send, &wire[..size], &no_handles[..0]);
}

/// Ends session `id`. If it was the last holder, the block is powered down.
fn close_session(kernel: &mut Kernel, wait: &CapabilityHandle, holds: &mut Holds, id: u64) {
    let Some(endpoint) = holds.endpoint(id) else {
        return;
    };
    let _ = kernel.wait_unregister(wait, &endpoint);
    if holds.close(id) {
        power_down(&mut Unproven);
    }
    let _ = kernel.channel_close(&endpoint);
}
