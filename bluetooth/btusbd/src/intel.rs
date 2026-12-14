use crate::vendor::{
    INTEL_BOOTUP_SUBEVENT, INTEL_ENTER_MANUFACTURER, INTEL_RESET, INTEL_SECURE_SEND,
    INTEL_VENDOR_EVENT, INTEL_WRITE_DDC, IntelIdentity,
};
use hci::command;
use hci::event::Event;
use hcilink::link::{Error, Link};
use hcilink::transport::{Fault, Transport};

pub const PACKAGE_VERSION: &[u8] = b"1";
pub const ROLE_FIRMWARE: &[u8] = b"sfi";
pub const ROLE_DDC: &[u8] = b"ddc";
pub const BOOT_DEADLINE_MS: u32 = 5_000;
pub const NAME_CAPACITY: usize = 16;

const CSS_HEADER_TYPE: u32 = 6;
const CSS_BYTES: usize = 128;
const PKEY_BYTES: usize = 260;
const SIGNATURE_BYTES: usize = 256;
const HEADER_BYTES: usize = CSS_BYTES + PKEY_BYTES + SIGNATURE_BYTES;
const HEADER_WORDS: u32 = (HEADER_BYTES / 4) as u32;
const SECURE_CHUNK: usize = 252;
const FRAGMENT_COMMAND: u8 = 0x00;
const FRAGMENT_DATA: u8 = 0x01;
const FRAGMENT_SIGNATURE: u8 = 0x02;
const FRAGMENT_PKEY: u8 = 0x03;
const MANUFACTURER_ENABLE: [u8; 2] = [0x01, 0x00];
const RESET_PARAMS: [u8; 8] = [0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; NAME_CAPACITY],
    len: usize,
}

impl Name {
    const fn new() -> Self {
        Self {
            bytes: [0; NAME_CAPACITY],
            len: 0,
        }
    }

    fn put(&mut self, byte: u8) {
        if let Some(slot) = self.bytes.get_mut(self.len) {
            *slot = byte;
            self.len += 1;
        }
    }

    fn text(&mut self, text: &[u8]) {
        for &byte in text {
            self.put(byte);
        }
    }

    fn hex(&mut self, value: u32, digits: u32) {
        for shift in (0..digits).rev() {
            let nibble = ((value >> (4 * shift)) & 0xF) as usize;
            self.put(HEX.get(nibble).copied().unwrap_or(b'0'));
        }
    }

    fn decimal(&mut self, value: u8) {
        let hundreds = value / 100;
        let tens = (value / 10) % 10;
        if hundreds > 0 {
            self.put(b'0' + hundreds);
        }
        if hundreds > 0 || tens > 0 {
            self.put(b'0' + tens);
        }
        self.put(b'0' + value % 10);
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }
}

pub fn firmware_name(identity: &IntelIdentity) -> Name {
    let mut name = Name::new();
    name.text(b"ibt-");
    match identity {
        IntelIdentity::Tlv(tlv) => {
            name.hex(tlv.cnvi_top & 0xFFF, 4);
            name.put(b'-');
            name.hex(tlv.cnvr_top & 0xFFF, 4);
        }
        IntelIdentity::Legacy(version) => {
            name.decimal(version.hw_variant);
            name.put(b'-');
            name.decimal(version.hw_revision);
            name.put(b'-');
            name.decimal(version.fw_variant);
        }
    }
    name
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Timeout,
    Error,
}

impl Outcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Timeout => "timeout",
            Self::Error => "error",
        }
    }
}

pub struct Images<'a> {
    pub firmware: &'a [u8],
    pub ddc: &'a [u8],
}

pub fn load<T: Transport>(
    link: &mut Link<T>,
    images: Images<'_>,
    log: &mut dyn FnMut(&str, Outcome, u32),
) -> bool {
    let loaded = step(link, log, "enter", enter)
        && step(link, log, "firmware", |link| {
            send_firmware(link, images.firmware)
        })
        && step(link, log, "ddc", |link| write_ddc(link, images.ddc))
        && step(link, log, "reset", reset_operational)
        && step(link, log, "bootup", wait_bootup);
    if !loaded {
        let mut reply = [0u8; 16];
        let _ = link.command(command::RESET, &[], &mut reply);
    }
    loaded
}

fn step<T: Transport>(
    link: &mut Link<T>,
    log: &mut dyn FnMut(&str, Outcome, u32),
    name: &str,
    body: impl FnOnce(&mut Link<T>) -> Result<(), Error>,
) -> bool {
    let started = link.now_ms();
    let result = body(link);
    let ms = u32::try_from(link.now_ms().saturating_sub(started)).unwrap_or(u32::MAX);
    let outcome = match result {
        Ok(()) => Outcome::Ok,
        Err(Error::Transport(Fault::Timeout)) => Outcome::Timeout,
        Err(_) => Outcome::Error,
    };
    log(name, outcome, ms);
    outcome == Outcome::Ok
}

fn enter<T: Transport>(link: &mut Link<T>) -> Result<(), Error> {
    let mut reply = [0u8; 16];
    link.command(INTEL_ENTER_MANUFACTURER, &MANUFACTURER_ENABLE, &mut reply)
        .map(drop)
}

fn css_header_matches(image: &[u8]) -> bool {
    let word = |offset: usize| {
        image
            .get(offset..offset + 4)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map(u32::from_le_bytes)
    };
    word(0) == Some(CSS_HEADER_TYPE) && word(4) == Some(HEADER_WORDS)
}

fn send_firmware<T: Transport>(link: &mut Link<T>, image: &[u8]) -> Result<(), Error> {
    if image.len() < HEADER_BYTES || !css_header_matches(image) {
        return Err(Error::Firmware);
    }
    let segments = [
        (FRAGMENT_COMMAND, 0, CSS_BYTES),
        (FRAGMENT_PKEY, CSS_BYTES, CSS_BYTES + PKEY_BYTES),
        (FRAGMENT_SIGNATURE, CSS_BYTES + PKEY_BYTES, HEADER_BYTES),
    ];
    for (kind, from, to) in segments {
        let part = image.get(from..to).ok_or(Error::Firmware)?;
        send_segment(link, kind, part)?;
    }
    let body = image.get(HEADER_BYTES..).ok_or(Error::Firmware)?;
    send_segment(link, FRAGMENT_DATA, body)
}

fn send_segment<T: Transport>(link: &mut Link<T>, kind: u8, bytes: &[u8]) -> Result<(), Error> {
    let mut reply = [0u8; 16];
    let mut params = [0u8; 1 + SECURE_CHUNK];
    for chunk in bytes.chunks(SECURE_CHUNK) {
        let packet = params.get_mut(..1 + chunk.len()).ok_or(Error::Firmware)?;
        packet[0] = kind;
        packet[1..].copy_from_slice(chunk);
        link.command(INTEL_SECURE_SEND, packet, &mut reply)?;
    }
    Ok(())
}

fn write_ddc<T: Transport>(link: &mut Link<T>, ddc: &[u8]) -> Result<(), Error> {
    if ddc.is_empty() {
        return Err(Error::Firmware);
    }
    let mut reply = [0u8; 16];
    link.command(INTEL_WRITE_DDC, ddc, &mut reply).map(drop)
}

fn reset_operational<T: Transport>(link: &mut Link<T>) -> Result<(), Error> {
    link.send_only(INTEL_RESET, &RESET_PARAMS)
}

fn wait_bootup<T: Transport>(link: &mut Link<T>) -> Result<(), Error> {
    let started = link.now_ms();
    let mut out = [0u8; 256];
    loop {
        let elapsed = link.now_ms().saturating_sub(started);
        let left = u64::from(BOOT_DEADLINE_MS)
            .checked_sub(elapsed)
            .filter(|left| *left > 0)
            .ok_or(Error::Transport(Fault::Timeout))?;
        let left = u32::try_from(left).unwrap_or(BOOT_DEADLINE_MS);
        if let Event::Other {
            code: INTEL_VENDOR_EVENT,
            params: [INTEL_BOOTUP_SUBEVENT, ..],
        } = link.next_event(&mut out, left)?
        {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vendor::{IntelVersion, TlvVersion};
    use hci::command::Opcode;
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    const DDC: [u8; 9] = [0x03, 0x28, 0x01, 0x1E, 0x04, 0x29, 0x01, 0x03, 0x00];
    const LEGACY_VERSION: [u8; 10] = [0x00, 0x37, 0x17, 0x10, 0x23, 0x05, 0x01, 0x14, 0x0A, 0x02];
    const BOOT_EVENT: [u8; 3] = [0xFF, 0x01, 0x02];

    struct Bench {
        answers: Vec<(Opcode, Vec<u8>)>,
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

        fn answer(mut self, opcode: Opcode, reply: &[u8]) -> Self {
            self.answers.push((opcode, reply.to_vec()));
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
            self.sent.push((opcode, packet[3..].to_vec()));
            if opcode == INTEL_RESET && self.boot_after_reset {
                self.events.push(BOOT_EVENT.to_vec());
            }
            if let Some((_, reply)) = self
                .answers
                .iter()
                .find(|(answered, _)| *answered == opcode)
            {
                let [lo, hi] = opcode.0.to_le_bytes();
                let mut event = vec![0x0E, 3 + reply.len() as u8, 1, lo, hi];
                event.extend_from_slice(reply);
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
            .answer(INTEL_ENTER_MANUFACTURER, &[0x00])
            .answer(INTEL_SECURE_SEND, &[0x00])
            .answer(INTEL_WRITE_DDC, &[0x00])
            .answer(command::RESET, &[0x00])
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
    fn firmware_fragments_reassemble_to_original_image_in_order() {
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
    fn missing_bootup_event_times_out_at_boot_deadline_and_resets_controller() {
        let mut bench = bring_up_answers(Bench::new());
        bench.boot_after_reset = false;
        let (ok, lines) = run(&mut bench, &firmware_image(16));
        assert!(!ok);
        let last = lines.last().expect("a step line");
        assert_eq!(
            (last.0.as_str(), last.1, last.2),
            ("bootup", Outcome::Timeout, BOOT_DEADLINE_MS)
        );
        assert_eq!(bench.opcodes().last(), Some(&command::RESET.0));
    }

    #[test]
    fn image_without_css_header_is_refused_before_any_fragment() {
        let mut bench = bring_up_answers(Bench::new());
        let mut image = firmware_image(16);
        image[0..4].copy_from_slice(&0u32.to_le_bytes());
        let (ok, lines) = run(&mut bench, &image);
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
    fn refused_secure_send_resets_controller_and_skips_ddc() {
        let mut bench = Bench::new()
            .answer(INTEL_ENTER_MANUFACTURER, &[0x00])
            .answer(INTEL_SECURE_SEND, &[0x0C])
            .answer(command::RESET, &[0x00]);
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
    fn legacy_version_names_firmware_by_decimal_hw_variant_hw_revision_fw_variant() {
        let version = IntelVersion::parse(&LEGACY_VERSION).expect("legacy version");
        assert_eq!(
            firmware_name(&IntelIdentity::Legacy(version)).as_bytes(),
            b"ibt-23-16-35"
        );
    }

    #[test]
    fn tlv_cnvi_and_cnvr_name_firmware_in_hex() {
        let tlv = TlvVersion {
            cnvi_top: 0x0040,
            cnvr_top: 0x0041,
            image_type: None,
        };
        assert_eq!(
            firmware_name(&IntelIdentity::Tlv(tlv)).as_bytes(),
            b"ibt-0040-0041"
        );
    }
}
