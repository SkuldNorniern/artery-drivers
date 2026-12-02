use crate::broadcom::{self, DOWNLOAD_MINIDRIVER, VERBOSE_CONFIG};
use crate::link::{Error, Link};
use crate::patch::{LAUNCH_RAM, WRITE_RAM};
use crate::transport::{Fault, Transport};
use hci::command::{self, Opcode};
use std::string::String;
use std::vec::Vec;

const SENT: usize = 16;
const IMAGE: [u8; 21] = [
    0x4C, 0xFC, 0x04, 0x00, 0x10, 0xAA, 0xBB, 0x4C, 0xFC, 0x04, 0x04, 0x00, 0x00, 0x00, 0x4E, 0xFC,
    0x04, 0x00, 0x00, 0x00, 0x00,
];

struct Scripted {
    sent: [u16; SENT],
    count: usize,
    refuse: Option<u16>,
    chip: u8,
    pending: Option<([u8; 7], usize)>,
}

impl Scripted {
    fn new(refuse: Option<Opcode>) -> Self {
        Self {
            sent: [0; SENT],
            count: 0,
            refuse: refuse.map(|opcode| opcode.0),
            chip: 0x0A,
            pending: None,
        }
    }

    fn opcodes(&self) -> &[u16] {
        &self.sent[..self.count]
    }
}

impl Transport for Scripted {
    fn now_ms(&mut self) -> u64 {
        0
    }

    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let opcode = u16::from_le_bytes([packet[0], packet[1]]);
        self.sent[self.count] = opcode;
        self.count += 1;
        let status = if self.refuse == Some(opcode) {
            0x0C
        } else {
            0x00
        };
        let second = if opcode == VERBOSE_CONFIG.0 {
            self.chip
        } else {
            0x00
        };
        let [lo, hi] = opcode.to_le_bytes();
        self.pending = Some(([0x0E, 0x05, 0x01, lo, hi, status, second], 7));
        Ok(())
    }

    fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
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
}

fn run(controller: &mut Scripted, image: &[u8]) -> (bool, Vec<(String, String)>) {
    run_patch(controller, Ok(image))
}

fn run_patch(
    controller: &mut Scripted,
    patch: Result<&[u8], &str>,
) -> (bool, Vec<(String, String)>) {
    let mut logs = Vec::new();
    let mut link = Link::new(controller);
    let ok = broadcom::setup(&mut link, patch, &mut |step, outcome| {
        logs.push((String::from(step), String::from(outcome)));
    });
    (ok, logs)
}

fn log(step: &str, outcome: &str) -> (String, String) {
    (String::from(step), String::from(outcome))
}

#[test]
fn the_chip_id_is_read_from_the_verbose_config_reply() {
    let mut controller = Scripted::new(None);
    controller.chip = 0x1B;
    let mut link = Link::new(&mut controller);
    assert_eq!(broadcom::chip_id(&mut link), Ok(0x1B));
    assert_eq!(controller.opcodes(), &[VERBOSE_CONFIG.0]);
}

#[test]
fn a_refused_verbose_config_yields_no_chip_id() {
    let mut controller = Scripted::new(Some(VERBOSE_CONFIG));
    let mut link = Link::new(&mut controller);
    assert_eq!(
        broadcom::chip_id(&mut link),
        Err(Error::Status {
            opcode: VERBOSE_CONFIG,
            status: 0x0C,
        })
    );
}

#[test]
fn the_firmware_name_spells_the_chip_and_subversion_in_lower_case_hex() {
    let (name, version) = broadcom::firmware_name(0x0A, 0x5678);
    assert_eq!(&name, b"bcm0a");
    assert_eq!(&version, b"5678");
    let (name, version) = broadcom::firmware_name(0xFE, 0x00AB);
    assert_eq!(&name, b"bcmfe");
    assert_eq!(&version, b"00ab");
}

#[test]
fn a_successful_setup_downloads_the_minidriver_then_the_records_then_resets() {
    let mut controller = Scripted::new(None);
    let (ok, logs) = run(&mut controller, &IMAGE);
    assert!(ok);
    assert_eq!(
        controller.opcodes(),
        &[
            DOWNLOAD_MINIDRIVER.0,
            WRITE_RAM.0,
            WRITE_RAM.0,
            LAUNCH_RAM.0,
            command::RESET.0,
        ]
    );
    assert_eq!(
        logs,
        [
            log("minidriver", "ok"),
            log("ram", "ok"),
            log("launch", "ok"),
            log("wait", "ok"),
            log("reset", "ok"),
        ]
    );
}

#[test]
fn a_refused_minidriver_sends_no_ram_record() {
    let mut controller = Scripted::new(Some(DOWNLOAD_MINIDRIVER));
    let (ok, logs) = run(&mut controller, &IMAGE);
    assert!(!ok);
    assert_eq!(controller.opcodes(), &[DOWNLOAD_MINIDRIVER.0]);
    assert_eq!(logs, [log("minidriver", "refused")]);
}

#[test]
fn a_refused_ram_record_stops_before_the_launch_and_names_the_step() {
    let mut controller = Scripted::new(Some(WRITE_RAM));
    let (ok, logs) = run(&mut controller, &IMAGE);
    assert!(!ok);
    assert!(!controller.opcodes().contains(&LAUNCH_RAM.0));
    assert_eq!(logs.last(), Some(&log("ram", "refused")));
}

#[test]
fn an_image_without_a_launch_record_sends_no_ram_record() {
    let mut controller = Scripted::new(None);
    let (ok, logs) = run(&mut controller, &IMAGE[..7]);
    assert!(!ok);
    assert_eq!(controller.opcodes(), &[DOWNLOAD_MINIDRIVER.0]);
    assert_eq!(logs.last(), Some(&log("launch", "no launch record")));
}

#[test]
fn a_refused_reset_leaves_the_controller_not_ready() {
    let mut controller = Scripted::new(Some(command::RESET));
    let (ok, logs) = run(&mut controller, &IMAGE);
    assert!(!ok);
    assert_eq!(logs.last(), Some(&log("reset", "refused")));
}

#[test]
fn a_missing_patch_keeps_the_rom_firmware_and_sends_no_command() {
    let mut controller = Scripted::new(None);
    let (ok, logs) = run_patch(&mut controller, Err("not installed"));
    assert!(ok);
    assert!(controller.opcodes().is_empty());
    assert_eq!(
        logs,
        [log("patch", "not installed"), log("firmware", "rom only")]
    );
}
