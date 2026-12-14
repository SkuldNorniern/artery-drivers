#![cfg_attr(not(test), no_std)]

pub mod clock;
pub mod dt;
pub mod ippc;
pub mod mmio;
pub mod phy;
pub mod refusal;
pub mod xhci;

#[cfg(test)]
mod fake;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::clock::{Answer, Endpoint};
use artery_abi::capability::CAPABILITY_DT_REGION_1;
use artery_abi::channel::{
    CHANNEL_MAX_MESSAGE_HANDLES, ChannelRecvHeader, ChannelRecvResult, ChannelSendHeader,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::CAPABILITY_SERVICE_CONNECTOR;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_CHANNEL_READABLE, WAIT_TRIGGER_LEVEL, WaitEvent, WaitRegistration,
};
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require};

/// Exit status of a refused bring-up.
const EXIT_REFUSED: i32 = 30;
/// How long clockd has to answer one request before the bring-up counts it silent.
const CLOCKD_REPLY_MS: i64 = 1000;

/// The channel to clockd, over the endpoint the kernel granted this driver.
struct Clockd<'a> {
    kernel: &'a mut Kernel,
    endpoint: CapabilityHandle,
}

impl Endpoint for Clockd<'_> {
    fn exchange(&mut self, request: &[u8], reply: &mut [u8]) -> Option<usize> {
        let header = ChannelSendHeader {
            channel: self.endpoint,
            key: 1,
            payload_len: request.len() as u32,
            handle_count: 0,
        };
        let no_handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
        if self
            .kernel
            .channel_send(&header, request, &no_handles[..0])
            .status
            != 0
            || !wait_readable(self.kernel, &self.endpoint, CLOCKD_REPLY_MS)
        {
            return None;
        }
        let mut handles = [CapabilityHandle::empty(); CHANNEL_MAX_MESSAGE_HANDLES];
        let header = ChannelRecvHeader {
            channel: self.endpoint,
            payload_cap: reply.len() as u32,
            handle_cap: handles.len() as u32,
        };
        let mut result = ChannelRecvResult::empty();
        if self
            .kernel
            .channel_recv(&header, reply, &mut handles, &mut result)
            .status
            != 0
        {
            return None;
        }
        Some(result.bytes as usize)
    }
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

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let _window = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let endpoint = require(&mut kernel, CAPABILITY_SERVICE_CONNECTOR);
    let mut clockd = Clockd {
        kernel: &mut kernel,
        endpoint,
    };
    let mut answers = [Answer::Silent; clock::GATES.len()];
    for (slot, gate) in answers.iter_mut().zip(clock::GATES.iter()) {
        *slot = clock::enable(&mut clockd, gate);
        write(
            clockd.kernel,
            console,
            &[
                Part::Text(b"xhcid: clock "),
                Part::Text(gate.name.as_bytes()),
                Part::Text(b": "),
                Part::Text(slot.reason().as_bytes()),
                Part::Text(b"\n"),
            ],
        );
    }
    let clocks = clock::state(&answers);
    // Every refusal on the path is decided before any register write, so all of them are logged.
    let refusals = ippc::refusals(clocks, dt::DR_MODE, ippc::HOST_POWER_CASE)
        .into_iter()
        .chain([phy::check().err()])
        .flatten();
    for refusal in refusals {
        write(
            clockd.kernel,
            console,
            &[
                Part::Text(b"xhcid: refused: "),
                Part::Text(refusal.reason().as_bytes()),
                Part::Text(b"\n"),
            ],
        );
    }
    exit(&mut kernel, EXIT_REFUSED)
}
