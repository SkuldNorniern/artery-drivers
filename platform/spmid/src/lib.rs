#![cfg_attr(not(test), no_std)]

pub mod hardware;
pub mod master;
pub mod regmap;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::hardware::HardwareBus;
use crate::master::Master;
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
use spmiproto::{MAX_ACCESS_BYTES, Reply, Request, Status};

/// Exit status when the master refuses to start on this board.
const EXIT_UNVERIFIED: i32 = 20;
/// Exit status when the endpoint cannot wait for a request.
const EXIT_NO_WAIT: i32 = 21;

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let mut master = Master::new(HardwareBus);
    if let Err(reason) = master.start() {
        write(
            &mut kernel,
            console,
            &[
                Part::Text(b"spmid: refusing to start: "),
                Part::Text(reason.as_bytes()),
                Part::Text(b"\n"),
            ],
        );
        exit(&mut kernel, EXIT_UNVERIFIED);
    }
    let endpoint = require(&mut kernel, CAPABILITY_SERVICE_CONNECTOR);
    write(&mut kernel, console, &[Part::Text(b"spmid: serving\n")]);
    serve(&mut kernel, &endpoint, &mut master)
}

fn serve(kernel: &mut Kernel, endpoint: &CapabilityHandle, master: &mut Master<HardwareBus>) -> ! {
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
    let mut out = [0u8; MAX_ACCESS_BYTES];
    let mut wire = [0u8; CHANNEL_MAX_MESSAGE_BYTES];
    loop {
        if kernel.wait(&wait, &mut events, WAIT_TIMEOUT_NONE).status != 0 {
            exit(kernel, EXIT_NO_WAIT);
        }
        while let Some((key, badge, length)) = receive(kernel, endpoint, &mut payload) {
            let (status, data_len) = match Request::decode(&payload[..length]) {
                Some(request) => match master.serve(badge, &request, &mut out) {
                    Ok(count) => (Status::Ok, count),
                    Err(status) => (status, 0),
                },
                None => (Status::Refused, 0),
            };
            let reply = Reply {
                status,
                data: &out[..data_len],
            };
            let Some(size) = reply.encode(&mut wire) else {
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

/// Takes one request off the endpoint. The badge is the kernel's stamp of the client's slave, not
/// anything the client wrote.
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
