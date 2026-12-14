//! The client side of one pin request. A client sends its request on the endpoint pinctrld
//! serves and waits for the reply on the same endpoint. The kernel stamps the client's badge on
//! that endpoint, so the request carries no identity.

use artery_abi::channel::{ChannelRecvHeader, ChannelRecvResult, ChannelSendHeader};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::Kernel;

use crate::{MAX_REQUEST_BYTES, REPLY_BYTES, Reply, Request};

const REPLY_MS: i64 = 5000;

/// Sends one request and waits for its reply. `None` when pinctrld did not answer in time, or
/// answered with bytes that are not a reply.
pub fn exchange(
    kernel: &mut Kernel,
    endpoint: &CapabilityHandle,
    request: Request<'_>,
) -> Option<Reply> {
    let mut buffer = [0u8; MAX_REQUEST_BYTES];
    let length = request.encode(&mut buffer)?;
    let header = ChannelSendHeader {
        channel: *endpoint,
        key: u64::from(request.op as u8),
        payload_len: length as u32,
        handle_count: 0,
    };
    if kernel.channel_send(&header, &buffer[..length], &[]).status != 0
        || !wait_readable(kernel, endpoint, REPLY_MS)
    {
        return None;
    }
    let mut payload = [0u8; REPLY_BYTES];
    let header = ChannelRecvHeader {
        channel: *endpoint,
        payload_cap: payload.len() as u32,
        handle_cap: 0,
    };
    let mut result = ChannelRecvResult::empty();
    if kernel
        .channel_recv(&header, &mut payload, &mut [], &mut result)
        .status
        != 0
    {
        return None;
    }
    Reply::decode(&payload[..(result.bytes as usize).min(REPLY_BYTES)])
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
