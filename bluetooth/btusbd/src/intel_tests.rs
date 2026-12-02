use crate::identify::identify;
use crate::intel::{Images, Outcome, firmware_name, load};
use crate::link::Link;
use crate::transport::{Fault, Transport};
use crate::vendor::{
    IMAGE_TYPE_BOOTLOADER, IMAGE_TYPE_OPERATIONAL, INTEL_ENTER_MANUFACTURER, INTEL_READ_VERSION,
    INTEL_RESET, INTEL_SECURE_SEND, INTEL_WRITE_DDC, Image, IntelIdentity,
};
use hci::command::{self, Opcode};
use std::string::String;
use std::vec;
use std::vec::Vec;

const LOCAL_INTEL: [u8; 9] = [0x00, 0x09, 0x00, 0x00, 0x0B, 0x02, 0x00, 0x00, 0x00];
const LEGACY_VERSION: [u8; 10] = [0x00, 0x37, 0x17, 0x10, 0x23, 0x05, 0x01, 0x14, 0x0A, 0x02];
const TLV_VERSION: [u8; 13] = [
    0x00, 0x10, 0x04, 0x40, 0x00, 0x00, 0x00, 0x11, 0x04, 0x41, 0x00, 0x00, 0x00,
];
const DDC: [u8; 9] = [0x03, 0x28, 0x01, 0x1E, 0x04, 0x29, 0x01, 0x03, 0x00];
const HEADER_BYTES: usize = 644;
const BOOT_EVENT: [u8; 3] = [0xFF, 0x01, 0x02];

struct Answer {
    opcode: Opcode,
    first: Option<u8>,
    reply: Vec<u8>,
}

struct Bench {
    answers: Vec<Answer>,
    sent: Vec<(Opcode, Vec<u8>)>,
    events: Vec<Vec<u8>>,
    boot_after_reset: bool,
    now: u64,
}

impl Bench {
    fn new() -> Self {
        Self {
            answers: Vec::new(),
            sent: Vec::new(),
            events: Vec::new(),
            boot_after_reset: true,
            now: 0,
        }
    }

    fn answer(mut self, opcode: Opcode, first: Option<u8>, reply: &[u8]) -> Self {
        self.answers.push(Answer {
            opcode,
            first,
            reply: reply.to_vec(),
        });
        self
    }

    fn opcodes(&self) -> Vec<u16> {
        self.sent.iter().map(|(opcode, _)| opcode.0).collect()
    }

    fn params_of(&self, opcode: Opcode) -> Vec<Vec<u8>> {
        self.sent
            .iter()
            .filter(|(sent, _)| *sent == opcode)
            .map(|(_, params)| params.clone())
            .collect()
    }
}

impl Transport for Bench {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault> {
        let opcode = Opcode(u16::from_le_bytes([packet[0], packet[1]]));
        let params = packet[3..].to_vec();
        let first = params.first().copied();
        self.sent.push((opcode, params));
        if opcode == INTEL_RESET && self.boot_after_reset {
            self.events.push(BOOT_EVENT.to_vec());
        }
        let found = self.answers.iter().find(|answer| {
            answer.opcode == opcode && answer.first.is_none_or(|f| Some(f) == first)
        });
        if let Some(answer) = found {
            let [lo, hi] = opcode.0.to_le_bytes();
            let mut event = vec![0x0E, 3 + answer.reply.len() as u8, 1, lo, hi];
            event.extend_from_slice(&answer.reply);
            self.events.push(event);
        }
        Ok(())
    }

    fn receive_event(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        if self.events.is_empty() {
            self.now += u64::from(timeout_ms);
            return Err(Fault::Timeout);
        }
        let event = self.events.remove(0);
        out[..event.len()].copy_from_slice(&event);
        Ok(event.len())
    }

    fn send_acl(&mut self, _: &[u8]) -> Result<(), Fault> {
        Err(Fault::Stalled)
    }

    fn receive_acl(&mut self, _: &mut [u8], _: u32) -> Result<usize, Fault> {
        Err(Fault::Timeout)
    }

    fn pause(&mut self, milliseconds: u32) {
        self.now += u64::from(milliseconds);
    }

    fn now_ms(&mut self) -> u64 {
        self.now
    }
}

fn firmware_image(body: usize) -> Vec<u8> {
    let mut image = vec![0u8; HEADER_BYTES + body];
    image[0..4].copy_from_slice(&6u32.to_le_bytes());
    image[4..8].copy_from_slice(&161u32.to_le_bytes());
    for (index, byte) in image.iter_mut().enumerate().skip(8) {
        *byte = (index % 251) as u8;
    }
    image
}

fn bring_up_answers(bench: Bench) -> Bench {
    bench
        .answer(INTEL_ENTER_MANUFACTURER, None, &[0x00])
        .answer(INTEL_SECURE_SEND, None, &[0x00])
        .answer(INTEL_WRITE_DDC, None, &[0x00])
        .answer(command::RESET, None, &[0x00])
}

fn run(bench: &mut Bench, firmware: &[u8]) -> (bool, Vec<(String, Outcome, u32)>) {
    let mut lines = Vec::new();
    let ok = load(
        &mut Link::new(bench),
        Images {
            firmware,
            ddc: &DDC,
        },
        &mut |name: &str, outcome, ms| lines.push((String::from(name), outcome, ms)),
    );
    (ok, lines)
}

#[test]
fn fragments_of_the_firmware_reassemble_to_the_image_in_order() {
    let firmware = firmware_image(600);
    let mut bench = bring_up_answers(Bench::new());
    let (ok, lines) = run(&mut bench, &firmware);
    assert!(ok);
    let names: Vec<&str> = lines.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(names, ["enter", "firmware", "ddc", "reset", "bootup"]);
    assert!(lines.iter().all(|(_, outcome, _)| *outcome == Outcome::Ok));

    let mut expected = vec![INTEL_ENTER_MANUFACTURER.0];
    expected.extend([INTEL_SECURE_SEND.0; 8]);
    expected.extend([INTEL_WRITE_DDC.0, INTEL_RESET.0]);
    assert_eq!(bench.opcodes(), expected);

    let fragments = bench.params_of(INTEL_SECURE_SEND);
    let kinds: Vec<u8> = fragments.iter().map(|params| params[0]).collect();
    let sizes: Vec<usize> = fragments.iter().map(|params| params.len() - 1).collect();
    assert_eq!(kinds, [0, 3, 3, 2, 2, 1, 1, 1]);
    assert_eq!(sizes, [128, 252, 8, 252, 4, 252, 252, 96]);
    let reassembled: Vec<u8> = fragments
        .iter()
        .flat_map(|params| params[1..].iter().copied())
        .collect();
    assert_eq!(reassembled, firmware);
    assert_eq!(bench.params_of(INTEL_WRITE_DDC), [DDC.to_vec()]);
    assert_eq!(
        bench.params_of(INTEL_RESET),
        [vec![0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]]
    );
}

#[test]
fn a_bootup_that_never_arrives_times_out_and_resets_the_controller() {
    let mut bench = bring_up_answers(Bench::new());
    bench.boot_after_reset = false;
    let (ok, lines) = run(&mut bench, &firmware_image(16));
    assert!(!ok);
    let last = lines.last().expect("a step line");
    assert_eq!(
        (last.0.as_str(), last.1, last.2),
        ("bootup", Outcome::Timeout, 5_000)
    );
    assert_eq!(bench.opcodes().last(), Some(&command::RESET.0));
}

#[test]
fn an_image_without_the_css_header_stops_before_any_firmware_command() {
    let mut bench = bring_up_answers(Bench::new());
    let (ok, lines) = run(&mut bench, &[0u8; 100]);
    assert!(!ok);
    assert_eq!(
        lines.last().map(|line| (line.0.as_str(), line.1)),
        Some(("firmware", Outcome::Error))
    );
    assert_eq!(
        bench.opcodes(),
        [INTEL_ENTER_MANUFACTURER.0, command::RESET.0]
    );
}

#[test]
fn a_refused_secure_send_leaves_the_controller_reset_and_skips_the_ddc() {
    let mut bench = Bench::new()
        .answer(INTEL_ENTER_MANUFACTURER, None, &[0x00])
        .answer(INTEL_SECURE_SEND, None, &[0x0C])
        .answer(command::RESET, None, &[0x00]);
    let (ok, lines) = run(&mut bench, &firmware_image(16));
    assert!(!ok);
    assert_eq!(
        lines.last().map(|line| (line.0.as_str(), line.1)),
        Some(("firmware", Outcome::Error))
    );
    assert_eq!(
        bench.opcodes(),
        [
            INTEL_ENTER_MANUFACTURER.0,
            INTEL_SECURE_SEND.0,
            command::RESET.0
        ]
    );
}

#[test]
fn a_tlv_version_names_the_firmware_from_cnvi_and_cnvr() {
    let mut bench = Bench::new()
        .answer(command::RESET, None, &[0x00])
        .answer(command::READ_LOCAL_VERSION, None, &LOCAL_INTEL)
        .answer(INTEL_READ_VERSION, Some(0xFF), &TLV_VERSION)
        .answer(INTEL_READ_VERSION, None, &LEGACY_VERSION);
    let identity = identify(&mut Link::new(&mut bench)).expect("identified");
    assert_eq!(bench.params_of(INTEL_READ_VERSION)[0], [0xFF]);
    let name = firmware_name(&identity.intel.expect("intel version"));
    assert_eq!(name.as_bytes(), b"ibt-0040-0041");
}

#[test]
fn a_legacy_version_names_the_firmware_from_hw_variant_revision_and_fw_variant() {
    let mut bench = Bench::new()
        .answer(command::RESET, None, &[0x00])
        .answer(command::READ_LOCAL_VERSION, None, &LOCAL_INTEL)
        .answer(INTEL_READ_VERSION, None, &LEGACY_VERSION);
    let identity = identify(&mut Link::new(&mut bench)).expect("identified");
    let name = firmware_name(&identity.intel.expect("intel version"));
    assert_eq!(name.as_bytes(), b"ibt-23-16-35");
}

const TLV_IMAGE_TAG: [u8; 3] = [0x1C, 0x01, 0x00];

fn identity_with_image(image: u8) -> IntelIdentity {
    let mut tlv = TLV_VERSION.to_vec();
    tlv.extend_from_slice(&TLV_IMAGE_TAG);
    *tlv.last_mut().expect("image tag") = image;
    let mut bench = Bench::new()
        .answer(command::RESET, None, &[0x00])
        .answer(command::READ_LOCAL_VERSION, None, &LOCAL_INTEL)
        .answer(INTEL_READ_VERSION, Some(0xFF), &tlv);
    identify(&mut Link::new(&mut bench))
        .expect("identified")
        .intel
        .expect("intel version")
}

#[test]
fn a_tlv_version_in_the_bootloader_state_names_the_bootloader_image() {
    let identity = identity_with_image(IMAGE_TYPE_BOOTLOADER);
    assert_eq!(identity.image(), Some(Image::Bootloader));
    assert_eq!(firmware_name(&identity).as_bytes(), b"ibt-0040-0041");
}

#[test]
fn a_tlv_version_in_the_operational_state_names_the_operational_image() {
    let identity = identity_with_image(IMAGE_TYPE_OPERATIONAL);
    assert_eq!(identity.image(), Some(Image::Operational));
}

#[test]
fn a_tlv_version_with_an_unknown_image_type_names_no_image() {
    assert_eq!(identity_with_image(0x05).image(), None);
}
