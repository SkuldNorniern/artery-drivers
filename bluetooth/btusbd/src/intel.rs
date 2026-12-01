use crate::link::{Error, Link};
use crate::transport::{Fault, Transport};
use crate::vendor::{
    INTEL_BOOTUP_SUBEVENT, INTEL_ENTER_MANUFACTURER, INTEL_RESET, INTEL_SECURE_SEND,
    INTEL_VENDOR_EVENT, INTEL_WRITE_DDC, IntelIdentity,
};
use hci::command;
use hci::event::Event;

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
