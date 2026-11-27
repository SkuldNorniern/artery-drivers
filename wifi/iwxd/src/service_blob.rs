use artery_abi::channel as abi_channel;
use artery_abi::memory::{MMAP_RIGHT_READ, MMAP_RIGHT_WRITE};
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TIMEOUT_NONE, WAIT_TRIGGER_LEVEL,
    WaitEvent, WaitRegistration,
};
use artery_program::Kernel;
use controlport::control;
use core::mem::size_of;
use core::slice::from_raw_parts;
use firmwareport::channel::{receive_reply, send_deliver, send_request};
use firmwareport::message::{Reply, Request, Status};

const REPLY_MS: i64 = 5000;
const PAGE: u64 = 4096;

pub fn wait_readable(kernel: &mut Kernel, channel: &CapabilityHandle, timeout_ms: i64) -> bool {
    let mut wait = CapabilityHandle::empty();
    if kernel.wait_create(&mut wait).errno != 0 {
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
    let ready = kernel.wait_register(&registration).errno == 0
        && kernel.wait(&wait, &mut events, timeout_ms).errno == 0;
    let _ = kernel.wait_close(&wait);
    ready
}

pub fn open_session(kernel: &mut Kernel, connector: &CapabilityHandle) -> Option<CapabilityHandle> {
    let request = control::ControlMessage::new(control::OP_CONNECT, 0);
    let header = abi_channel::ChannelSendHeader {
        channel: *connector,
        key: u64::from(control::OP_CONNECT),
        payload_len: size_of::<control::ControlMessage>() as u32,
        handle_count: 0,
    };
    if kernel
        .channel_send(&header, control::as_bytes(&request), &[])
        .errno
        != 0
        || !wait_readable(kernel, connector, WAIT_TIMEOUT_NONE)
    {
        return None;
    }
    let mut payload = [0u8; abi_channel::CHANNEL_MAX_MESSAGE_BYTES];
    let mut handles = [CapabilityHandle::empty(); 1];
    let header = abi_channel::ChannelRecvHeader {
        channel: *connector,
        payload_cap: payload.len() as u32,
        handle_cap: handles.len() as u32,
    };
    let mut result = abi_channel::ChannelRecvResult::empty();
    if kernel
        .channel_recv(&header, &mut payload, &mut handles, &mut result)
        .errno
        != 0
    {
        return None;
    }
    let length = (result.bytes as usize).min(payload.len());
    let message = control::from_bytes(&payload[..length])?;
    (message.op == control::OP_SESSION && result.handles == 1).then_some(handles[0])
}

fn reply(kernel: &mut Kernel, session: &CapabilityHandle) -> Result<Reply, &'static [u8]> {
    if !wait_readable(kernel, session, REPLY_MS) {
        return Err(b"no answer");
    }
    receive_reply(kernel, session).ok_or(b"no reply")
}

/// Describes the blob, creates a memory object of its size charged to this driver, has the
/// service fill it, and maps the object read-only. The service's own memory does not grow with
/// the blob.
pub fn fetch(
    kernel: &mut Kernel,
    session: &CapabilityHandle,
    request: &Request<'_>,
) -> Result<&'static [u8], &'static [u8]> {
    if !send_request(kernel, session, request) {
        return Err(b"no answer");
    }
    let described = reply(kernel, session)?;
    match described.status {
        Status::Ready => {}
        Status::NotInstalled => return Err(b"not installed"),
        Status::Unsigned => return Err(b"unsigned"),
        Status::Corrupt => return Err(b"corrupt"),
        Status::Unavailable => return Err(b"store unavailable"),
        Status::ReadFailed => return Err(b"read failed"),
        Status::BufferTooSmall => return Err(b"buffer too small"),
        Status::BufferRefused => return Err(b"buffer refused"),
    }
    let length = described.length;
    let mut object = CapabilityHandle::empty();
    let rights = (MMAP_RIGHT_READ | MMAP_RIGHT_WRITE) as u32;
    if kernel
        .mem_object_create(u64::from(length).next_multiple_of(PAGE), &mut object)
        .errno
        != 0
    {
        return Err(b"no memory for the blob");
    }
    let mut duplicate = CapabilityHandle::empty();
    if kernel
        .mem_object_narrow(&object, rights, &mut duplicate)
        .errno
        != 0
    {
        return Err(b"no memory for the blob");
    }
    if !send_deliver(kernel, session, request, length, &duplicate) {
        return Err(b"no delivery");
    }
    if reply(kernel, session)?.status != Status::Ready {
        return Err(b"delivery refused");
    }
    let mut read_only = CapabilityHandle::empty();
    if kernel
        .mem_object_narrow(&object, MMAP_RIGHT_READ as u32, &mut read_only)
        .errno
        != 0
    {
        return Err(b"map refused");
    }
    let _ = kernel.mem_object_close(&object);
    let mut base = 0u64;
    if kernel
        .mem_object_map(&read_only, MMAP_RIGHT_READ as u32, &mut base)
        .errno
        != 0
    {
        return Err(b"map refused");
    }
    // SAFETY: the kernel mapped `length` readable bytes at `base` for the life of the process.
    Ok(unsafe { from_raw_parts(base as *const u8, length as usize) })
}
