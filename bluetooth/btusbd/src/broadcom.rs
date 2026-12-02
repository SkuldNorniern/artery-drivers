use crate::link::{Error, Link};
use crate::patch;
use crate::transport::Transport;
use hci::command::{self, Opcode};

pub const VERBOSE_CONFIG: Opcode = Opcode::new(0x3F, 0x079);
pub const DOWNLOAD_MINIDRIVER: Opcode = Opcode::new(0x3F, 0x02E);
pub const SETTLE_MS: u32 = 300;

const NAME_PREFIX: &[u8; 3] = b"bcm";
const HEX: &[u8; 16] = b"0123456789abcdef";

pub const CHIP_NAME_BYTES: usize = 5;
pub const VERSION_BYTES: usize = 4;

pub fn chip_id<T: Transport>(link: &mut Link<T>) -> Result<u8, Error> {
    let mut reply = [0u8; 8];
    let len = link.command(VERBOSE_CONFIG, &[], &mut reply)?;
    match reply.get(..len) {
        Some([0, chip, ..]) => Ok(*chip),
        _ => Err(Error::NoReply),
    }
}

fn hex_digits<const N: usize>(value: u32, out: &mut [u8; N]) {
    for (index, digit) in out.iter_mut().rev().enumerate() {
        *digit = HEX[((value >> (4 * index)) & 0xF) as usize];
    }
}

pub fn firmware_name(chip: u8, subversion: u16) -> ([u8; CHIP_NAME_BYTES], [u8; VERSION_BYTES]) {
    let mut name = [0u8; CHIP_NAME_BYTES];
    name[..3].copy_from_slice(NAME_PREFIX);
    let mut digits = [0u8; 2];
    hex_digits(u32::from(chip), &mut digits);
    name[3..].copy_from_slice(&digits);
    let mut version = [0u8; VERSION_BYTES];
    hex_digits(u32::from(subversion), &mut version);
    (name, version)
}

pub fn setup<T: Transport>(
    link: &mut Link<T>,
    patch: Result<&[u8], &str>,
    log: &mut dyn FnMut(&str, &str),
) -> bool {
    let image = match patch {
        Ok(image) => image,
        Err(reason) => {
            log("patch", reason);
            log("firmware", "rom only");
            return true;
        }
    };
    let mut reply = [0u8; 16];
    if let Err(error) = link.command(DOWNLOAD_MINIDRIVER, &[], &mut reply) {
        log("minidriver", error.reason());
        return false;
    }
    log("minidriver", "ok");
    if patch::apply(link, image, log).is_err() {
        return false;
    }
    link.pause(SETTLE_MS);
    log("wait", "ok");
    match link.command(command::RESET, &[], &mut reply) {
        Ok(_) => {
            log("reset", "ok");
            true
        }
        Err(error) => {
            log("reset", error.reason());
            false
        }
    }
}
