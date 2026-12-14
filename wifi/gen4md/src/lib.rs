#![cfg_attr(not(test), no_std)]

#[cfg(target_os = "artery")]
use artery_panic as _;

pub mod mcu;
pub mod netd;
pub mod wfdma;

use artery_abi::capability::{CAPABILITY_DT_IRQ_1, CAPABILITY_DT_REGION_1};
use artery_abi::channel::{
    CHANNEL_MAX_MESSAGE_BYTES, CHANNEL_MAX_MESSAGE_HANDLES, ChannelRecvHeader, ChannelRecvResult,
    ChannelSendHeader,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::CAPABILITY_SERVICE_BROKER;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};
use conninfraproto::{Op, REPLY_BYTES, REQUEST_BYTES, Reply, Status, decode_reply, encode_request};
use controlport::channel::connect_named;

const STAYS_DOWN: i32 = 0;
/// The named service the driver asks for. The supervisor connects it to the service that offers it.
const CONNINFRA: &[u8] = b"conninfra";
/// How long the driver waits for conninfrad to answer a power request.
const REPLY_MS: i64 = 5000;

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let _wfdma = require(&mut kernel, CAPABILITY_DT_IRQ_1);
    let broker = require(&mut kernel, CAPABILITY_SERVICE_BROKER);
    write(
        &mut kernel,
        console,
        &[Part::Text(b"gen4md: step=probe outcome=ok\n")],
    );

    let Some(session) = connect_named(&mut kernel, &broker, CONNINFRA) else {
        write(
            &mut kernel,
            console,
            &[Part::Text(
                b"gen4md: step=conninfra outcome=not-connected\n",
            )],
        );
        exit(&mut kernel, STAYS_DOWN)
    };
    match ask(&mut kernel, &session, Op::PowerUp) {
        Some(Reply {
            status: Status::Ok, ..
        }) => {
            write(
                &mut kernel,
                console,
                &[Part::Text(b"gen4md: step=conninfra outcome=up\n")],
            );
            report_netd(&mut kernel, console);
        }
        Some(Reply { status, step }) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"gen4md: step=conninfra outcome=refused at="),
                    Part::Text(step.map_or("none", |step| step.name()).as_bytes()),
                    Part::Text(b" status="),
                    Part::Number(status as u32),
                    Part::Text(b"\n"),
                ],
            );
        }
        None => {
            write(
                &mut kernel,
                console,
                &[Part::Text(b"gen4md: step=conninfra outcome=no-answer\n")],
            );
        }
    };
    exit(&mut kernel, STAYS_DOWN)
}

/// Asks netd to register the link. The registration is refused until the join is proven on the device.
fn report_netd(kernel: &mut Kernel, console: CapabilityHandle) {
    let outcome: &[u8] = match netd::register() {
        Ok(()) => b"registered",
        Err(refusal) => {
            write(
                kernel,
                console,
                &[
                    Part::Text(b"gen4md: step=netd outcome=refused gap="),
                    Part::Text(refusal.gap.as_bytes()),
                    Part::Text(b"\n"),
                ],
            );
            return;
        }
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"gen4md: step=netd outcome="),
            Part::Text(outcome),
            Part::Text(b"\n"),
        ],
    );
}

/// Sends one request to conninfrad and waits for its reply. `None` when no reply arrives or the reply
/// is malformed.
fn ask(kernel: &mut Kernel, session: &CapabilityHandle, op: Op) -> Option<Reply> {
    let mut request = [0u8; REQUEST_BYTES];
    let size = encode_request(op, &mut request)?;
    let header = ChannelSendHeader {
        channel: *session,
        key: u64::from(op as u8),
        payload_len: size as u32,
        handle_count: 0,
    };
    let no_handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    if kernel
        .channel_send(&header, &request[..size], &no_handles[..0])
        .status
        != 0
        || !wait_readable(kernel, session, REPLY_MS)
    {
        return None;
    }
    let mut payload = [0u8; CHANNEL_MAX_MESSAGE_BYTES];
    let mut handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
    let header = ChannelRecvHeader {
        channel: *session,
        payload_cap: payload.len() as u32,
        handle_cap: handles.len() as u32,
    };
    let mut result = ChannelRecvResult::empty();
    if kernel
        .channel_recv(&header, &mut payload, &mut handles, &mut result)
        .status
        != 0
    {
        return None;
    }
    let length = (result.bytes as usize).min(REPLY_BYTES);
    decode_reply(&payload[..length])
}

fn wait_readable(kernel: &mut Kernel, channel: &CapabilityHandle, timeout_ms: i64) -> bool {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).status != 0 {
        return false;
    }
    let registration = WaitRegistration {
        wait,
        subject: *channel,
        key: 1,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_CHANNEL_READABLE,
    };
    let mut events = [WaitEvent::empty(); 2];
    let ready = kernel.wait_register(&registration).status == 0
        && kernel.wait(&wait, &mut events, timeout_ms).status == 0;
    let _ = kernel.wait_close(&wait);
    ready
}
