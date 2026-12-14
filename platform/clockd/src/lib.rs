#![cfg_attr(not(test), no_std)]

//! `clockd` owns the top and peripheral clock gate registers of the MT6897. A client asks for a
//! gate by its device tree bank and index. Only a gate whose register facts are proven is touched.

pub mod client;
pub mod gates;
pub mod service;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::gates::GATES;
use crate::service::answer;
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
use clockproto::Status;

/// Exit status when the endpoint cannot wait for a request.
const EXIT_NO_WAIT: i32 = 21;

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let endpoint = require(&mut kernel, CAPABILITY_SERVICE_CONNECTOR);
    write(&mut kernel, console, &[Part::Text(b"clockd: serving\n")]);
    serve(&mut kernel, console, &endpoint)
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
    let mut events = [WaitEvent::empty(); 2];
    let mut payload = [0u8; CHANNEL_MAX_MESSAGE_BYTES];
    loop {
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            exit(kernel, EXIT_NO_WAIT);
        }
        while let Some((key, badge, length)) = receive(kernel, endpoint, &mut payload) {
            let status = answer(GATES, badge, &payload[..length]);
            if status != Status::Ok {
                write(
                    kernel,
                    console,
                    &[
                        Part::Text(b"clockd: refused: "),
                        Part::Text(status.reason().as_bytes()),
                        Part::Text(b"\n"),
                    ],
                );
            }
            reply(kernel, endpoint, key, status);
        }
    }
}

fn reply(kernel: &mut Kernel, endpoint: &CapabilityHandle, key: u64, status: Status) {
    let wire = [status as u8];
    let header = ChannelSendHeader {
        channel: *endpoint,
        key,
        payload_len: wire.len() as u32,
        handle_count: 0,
    };
    let no_handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    let _ = kernel.channel_send(&header, &wire, &no_handles[..0]);
}

/// Takes one request off the endpoint. The badge is the kernel's stamp of the client.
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
