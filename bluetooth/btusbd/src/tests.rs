use crate::identify::identify;
use crate::link::{Error, Link};
use crate::transport::{Fault, Transport};
use crate::vendor::{INTEL_READ_VERSION, IntelIdentity, IntelVersion, Vendor};
use hci::command::{self, Opcode};

const REPLIES: usize = 4;

struct Canned {
    opcode: Opcode,
    params: [u8; 12],
    len: usize,
}

struct Controller {
    replies: [Option<Canned>; REPLIES],
    pending: Option<([u8; 64], usize)>,
    silent: bool,
    noise: bool,
}

impl Controller {
    fn new() -> Self {
        Self {
            replies: [const { None }; REPLIES],
            pending: None,
            silent: false,
            noise: false,
        }
    }

    fn answer(mut self, opcode: Opcode, params: &[u8]) -> Self {
        let mut canned = Canned {
            opcode,
            params: [0; 12],
            len: params.len(),
        };
        canned.params[..params.len()].copy_from_slice(params);
        if let Some(slot) = self.replies.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(canned);
        }
        self
    }
}

impl Transport for Controller {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let opcode = Opcode(u16::from_le_bytes([packet[0], packet[1]]));
        if self.silent {
            return Ok(());
        }
        let Some(canned) = self
            .replies
            .iter()
            .flatten()
            .find(|canned| canned.opcode == opcode)
        else {
            return Ok(());
        };
        let [lo, hi] = opcode.0.to_le_bytes();
        let mut event = [0u8; 64];
        event[..5].copy_from_slice(&[0x0E, 3 + canned.len as u8, 1, lo, hi]);
        event[5..5 + canned.len].copy_from_slice(&canned.params[..canned.len]);
        self.pending = Some((event, 5 + canned.len));
        Ok(())
    }

    fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
        if self.noise {
            out[..3].copy_from_slice(&[0x01, 0x01, 0x00]);
            return Ok(3);
        }
        let (event, len) = self.pending.take().ok_or(Fault::Timeout)?;
        out[..len].copy_from_slice(&event[..len]);
        Ok(len)
    }

    fn send_acl(&mut self, _: &[u8]) -> Result<(), Fault> {
        Err(Fault::Stalled)
    }

    fn receive_acl(&mut self, _: &mut [u8], _: u32) -> Result<usize, Fault> {
        Err(Fault::Timeout)
    }

    fn pause(&mut self, _: u32) {}

    fn now_ms(&mut self) -> u64 {
        0
    }
}

const LOCAL_BROADCOM: [u8; 9] = [0x00, 0x06, 0x34, 0x12, 0x06, 0x0F, 0x00, 0x78, 0x56];
const LOCAL_INTEL: [u8; 9] = [0x00, 0x09, 0x00, 0x00, 0x0B, 0x02, 0x00, 0x00, 0x00];
const INTEL_VERSION: [u8; 10] = [0x00, 0x37, 0x17, 0x10, 0x23, 0x05, 0x01, 0x14, 0x0A, 0x02];

#[test]
fn command_round_trip_returns_the_completion_parameters() {
    let mut link = Link::new(Controller::new().answer(command::RESET, &[0x00]));
    let mut reply = [0u8; 8];
    assert_eq!(link.command(command::RESET, &[], &mut reply), Ok(1));
    assert_eq!(reply[0], 0x00);
}

#[test]
fn nonzero_completion_status_is_reported_with_its_opcode() {
    let mut link = Link::new(Controller::new().answer(command::RESET, &[0x0C]));
    let mut reply = [0u8; 8];
    assert_eq!(
        link.command(command::RESET, &[], &mut reply),
        Err(Error::Status {
            opcode: command::RESET,
            status: 0x0C,
        })
    );
}

#[test]
fn a_silent_controller_surfaces_the_transport_timeout() {
    let mut controller = Controller::new();
    controller.silent = true;
    let mut link = Link::new(controller);
    let mut reply = [0u8; 8];
    assert_eq!(
        link.command(command::RESET, &[], &mut reply),
        Err(Error::Transport(Fault::Timeout))
    );
}

#[test]
fn unrelated_events_stop_being_read_after_the_event_budget() {
    let mut controller = Controller::new();
    controller.noise = true;
    let mut link = Link::new(controller);
    let mut reply = [0u8; 8];
    assert_eq!(
        link.command(command::RESET, &[], &mut reply),
        Err(Error::NoReply)
    );
}

#[test]
fn a_reply_buffer_smaller_than_the_parameters_is_refused() {
    let mut link =
        Link::new(Controller::new().answer(command::READ_LOCAL_VERSION, &LOCAL_BROADCOM));
    let mut reply = [0u8; 2];
    assert_eq!(
        link.command(command::READ_LOCAL_VERSION, &[], &mut reply),
        Err(Error::ReplyBuffer)
    );
}

#[test]
fn identify_reads_broadcom_version_without_a_vendor_read() {
    let controller = Controller::new()
        .answer(command::RESET, &[0x00])
        .answer(command::READ_LOCAL_VERSION, &LOCAL_BROADCOM);
    let mut link = Link::new(controller);
    let identity = identify(&mut link).ok();
    assert_eq!(identity.map(|id| id.vendor), Some(Some(Vendor::Broadcom)));
    assert_eq!(identity.map(|id| id.intel), Some(None));
    assert_eq!(identity.map(|id| id.local.lmp_subversion), Some(0x5678));
}

#[test]
fn identify_reads_intel_version_after_the_standard_version() {
    let controller = Controller::new()
        .answer(command::RESET, &[0x00])
        .answer(command::READ_LOCAL_VERSION, &LOCAL_INTEL)
        .answer(INTEL_READ_VERSION, &INTEL_VERSION);
    let mut link = Link::new(controller);
    let identity = identify(&mut link).ok();
    assert_eq!(identity.map(|id| id.vendor), Some(Some(Vendor::Intel)));
    assert_eq!(
        identity.and_then(|id| id.intel),
        Some(IntelIdentity::Legacy(IntelVersion {
            hw_platform: 0x37,
            hw_variant: 0x17,
            hw_revision: 0x10,
            fw_variant: 0x23,
            fw_revision: 0x05,
            fw_build_num: 0x01,
            fw_build_ww: 0x14,
            fw_build_yy: 0x0A,
            fw_patch_num: 0x02,
        }))
    );
}

#[test]
fn an_unknown_company_identifies_without_a_vendor_hook() {
    let mut local = LOCAL_BROADCOM;
    local[5] = 0x34;
    local[6] = 0x12;
    let controller = Controller::new()
        .answer(command::RESET, &[0x00])
        .answer(command::READ_LOCAL_VERSION, &local);
    let identity = identify(&mut Link::new(controller)).ok();
    assert_eq!(identity.map(|id| id.vendor), Some(None));
}
