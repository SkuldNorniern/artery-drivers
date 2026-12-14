#![cfg_attr(not(test), no_std)]

//! `pinctrld` owns the MT6897 pin controller. A client names a pin by its device tree name and
//! asks for a mux mode, a direction, a level or a pull. Only a field whose register facts are
//! proven is written, and only for a pin the client's grant covers.

pub mod pins;
pub mod service;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::pins::{Block, PINS};
use crate::service::{CLIENTS, Window, answer};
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
use pinproto::{Reply, Status};

/// The register blocks the base window covers.
const GRANTED: &[Block] = &[Block::Base];
/// Exit status when the endpoint cannot wait for a request.
const EXIT_NO_WAIT: i32 = 21;

/// The base register window, read and written one word at a time through the region grant.
struct Region<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl Window for Region<'_> {
    fn read(&mut self, block: Block, offset: u32) -> Option<u32> {
        if block != Block::Base {
            return None;
        }
        let reply = self.kernel.region_read(self.window, u64::from(offset), 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn write(&mut self, block: Block, offset: u32, value: u32) -> bool {
        block == Block::Base
            && self
                .kernel
                .region_write(self.window, u64::from(offset), 4, u64::from(value))
                .status
                == 0
    }
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let endpoint = require(&mut kernel, CAPABILITY_SERVICE_CONNECTOR);
    let window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    write(&mut kernel, console, &[Part::Text(b"pinctrld: serving\n")]);
    serve(&mut kernel, console, &endpoint, &window)
}

fn serve(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    endpoint: &CapabilityHandle,
    window: &CapabilityHandle,
) -> ! {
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
            let mut region = Region {
                kernel: &mut *kernel,
                window,
            };
            let reply = answer(
                PINS,
                CLIENTS,
                GRANTED,
                badge,
                &payload[..length],
                &mut region,
            );
            if reply.status != Status::Ok {
                write(
                    kernel,
                    console,
                    &[
                        Part::Text(b"pinctrld: refused: "),
                        Part::Text(reply.status.reason().as_bytes()),
                        Part::Text(b"\n"),
                    ],
                );
            }
            send(kernel, endpoint, key, reply);
        }
    }
}

fn send(kernel: &mut Kernel, endpoint: &CapabilityHandle, key: u64, reply: Reply) {
    let wire = reply.encode();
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
