#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

pub mod hardware;
pub mod holds;
pub mod power;

use crate::hardware::Unproven;
use crate::holds::{Full, Holds};
use crate::power::{Failed, Fault, power_down, power_on};
use artery_abi::capability::CAPABILITY_DT_REGION_1;
use artery_abi::channel::{
    CHANNEL_MAX_MESSAGE_BYTES, CHANNEL_MAX_MESSAGE_HANDLES, ChannelRecvHeader, ChannelRecvResult,
    ChannelSendHeader,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::CAPABILITY_SERVICE_CONNECTOR;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TIMEOUT_NONE, WAIT_TRIGGER_LEVEL,
    WaitEvent, WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use conninfraproto::{Op, REPLY_BYTES, Reply, Status, decode_request, encode_reply};

/// Exit status when the endpoint cannot wait for a request.
const EXIT_NO_WAIT: i32 = 21;

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let endpoint = require(&mut kernel, CAPABILITY_SERVICE_CONNECTOR);
    write(
        &mut kernel,
        console,
        &[Part::Text(b"conninfrad: serving\n")],
    );
    serve(&mut kernel, console, &endpoint)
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
    let outcome: &[u8] = match failed.fault {
        Fault::Unproven(_) => b"refused",
        Fault::Timeout => b"timeout",
        Fault::Bus => b"bus",
    };
    let gap = match failed.fault {
        Fault::Unproven(gap) => gap,
        Fault::Timeout | Fault::Bus => "",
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

/// Applies one request from `client` and returns the reply. The block is powered by the first holder
/// and released after the last one.
fn handle(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    holds: &mut Holds,
    op: Op,
    client: u64,
) -> Reply {
    let ok = Reply {
        status: Status::Ok,
        step: None,
    };
    match op {
        Op::PowerUp => match holds.hold(client) {
            Err(Full) => Reply {
                status: Status::Refused,
                step: None,
            },
            Ok(false) => ok,
            Ok(true) => match power_on(&mut Unproven) {
                Ok(()) => ok,
                Err(failed) => {
                    // The steps that completed are already reverted by `power_on`. The client's hold
                    // is dropped so the table does not record a block that is not powered.
                    let _ = holds.release(client);
                    log_failure(kernel, console, failed);
                    Reply {
                        status: status_of(failed.fault),
                        step: Some(failed.step),
                    }
                }
            },
        },
        Op::PowerDown => {
            if holds.release(client) {
                power_down(&mut Unproven);
            }
            ok
        }
    }
}

fn serve(kernel: &mut Kernel, console: CapabilityHandle, endpoint: &CapabilityHandle) -> ! {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        exit(kernel, EXIT_NO_WAIT);
    }
    let registration = WaitRegistration {
        wait,
        subject: *endpoint,
        key: 1,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_CHANNEL_READABLE,
    };
    if kernel.wait_register(&registration).status != 0 {
        exit(kernel, EXIT_NO_WAIT);
    }
    let mut holds = Holds::new();
    let mut events = [WaitEvent::empty(); 2];
    let mut payload = [0u8; CHANNEL_MAX_MESSAGE_BYTES];
    let mut wire = [0u8; REPLY_BYTES];
    loop {
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            exit(kernel, EXIT_NO_WAIT);
        }
        while let Some((key, client, length)) = receive(kernel, endpoint, &mut payload) {
            let reply = match decode_request(&payload[..length]) {
                Some(op) => handle(kernel, console, &mut holds, op, client),
                None => Reply {
                    status: Status::Refused,
                    step: None,
                },
            };
            let Some(size) = encode_reply(&reply, &mut wire) else {
                continue;
            };
            let header = ChannelSendHeader {
                channel: *endpoint,
                key,
                payload_len: size as u32,
                handle_count: 0,
            };
            let no_handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
            let _ = kernel.channel_send(&header, &wire[..size], &no_handles[..0]);
        }
    }
}

/// Takes one request off the endpoint. The badge is the kernel's stamp of the client, not anything the
/// client wrote.
fn receive(
    kernel: &mut Kernel,
    endpoint: &CapabilityHandle,
    payload: &mut [u8; CHANNEL_MAX_MESSAGE_BYTES],
) -> Option<(u64, u64, usize)> {
    let mut handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    let header = ChannelRecvHeader {
        channel: *endpoint,
        payload_cap: payload.len() as u32,
        handle_cap: handles.len() as u32,
    };
    let mut result = ChannelRecvResult::empty();
    if kernel
        .channel_recv(&header, payload, &mut handles, &mut result)
        .status
        != 0
    {
        return None;
    }
    let length = (result.bytes as usize).min(payload.len());
    Some((result.key, result.badge, length))
}
