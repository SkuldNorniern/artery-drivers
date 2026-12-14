//! The conninfra client side: one request, one reply, on a session that the broker connected by name.
//!
//! Invariant: a reply is trusted only when it decodes to a known status and step. Anything else is
//! `None`, so the caller reports no answer instead of acting on it.

#![cfg_attr(not(test), no_std)]

use artery_abi::channel::{
    CHANNEL_MAX_MESSAGE_BYTES, CHANNEL_MAX_MESSAGE_HANDLES, ChannelRecvHeader, ChannelRecvResult,
    ChannelSendHeader,
};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::Kernel;
use conninfraproto::{REPLY_BYTES, REQUEST_BYTES, Reply, Request, decode_reply, encode_request};

/// How long the driver waits for conninfrad to answer a power request.
pub const REPLY_MS: i64 = 5000;

pub fn ask(kernel: &mut Kernel, session: &CapabilityHandle, asked: Request) -> Option<Reply> {
    let mut request = [0u8; REQUEST_BYTES];
    let size = encode_request(asked, &mut request)?;
    let header = ChannelSendHeader {
        channel: *session,
        key: u64::from(request[0]),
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
