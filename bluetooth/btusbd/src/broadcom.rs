use crate::patch;
use hci::command::{self, Opcode};
use hcilink::link::{Error, Link};
use hcilink::transport::Transport;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::{LAUNCH_RAM, WRITE_RAM};
    use hcilink::transport::Fault;
    use std::string::String;
    use std::vec::Vec;

    const SENT: usize = 16;
    const IMAGE: [u8; 21] = [
        0x4C, 0xFC, 0x04, 0x00, 0x10, 0xAA, 0xBB, 0x4C, 0xFC, 0x04, 0x04, 0x00, 0x00, 0x00, 0x4E,
        0xFC, 0x04, 0x00, 0x00, 0x00, 0x00,
    ];

    struct Scripted {
        sent: [u16; SENT],
        count: usize,
        refuse: Option<u16>,
        pending: Option<[u8; 6]>,
    }

    impl Scripted {
        fn new(refuse: Option<Opcode>) -> Self {
            Self {
                sent: [0; SENT],
                count: 0,
                refuse: refuse.map(|opcode| opcode.0),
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
            let [lo, hi] = opcode.to_le_bytes();
            self.pending = Some([0x0E, 4, 1, lo, hi, status]);
            Ok(())
        }

        fn receive_event(&mut self, out: &mut [u8], _: u32) -> Result<usize, Fault> {
            let event = self.pending.take().ok_or(Fault::Timeout)?;
            out[..event.len()].copy_from_slice(&event);
            Ok(event.len())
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
        let ok = setup(&mut link, patch, &mut |step, outcome| {
            logs.push((String::from(step), String::from(outcome)));
        });
        (ok, logs)
    }

    fn log(step: &str, outcome: &str) -> (String, String) {
        (String::from(step), String::from(outcome))
    }

    #[test]
    fn firmware_name_is_bcm_chip_hex_then_subversion_hex_in_lower_case() {
        let (name, version) = firmware_name(0x0A, 0x5678);
        assert_eq!(&name, b"bcm0a");
        assert_eq!(&version, b"5678");
        let (name, version) = firmware_name(0xFE, 0x00AB);
        assert_eq!(&name, b"bcmfe");
        assert_eq!(&version, b"00ab");
    }

    #[test]
    fn setup_sends_minidriver_then_ram_records_then_reset_in_order() {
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
    fn refused_minidriver_sends_no_ram_record() {
        let mut controller = Scripted::new(Some(DOWNLOAD_MINIDRIVER));
        let (ok, logs) = run(&mut controller, &IMAGE);
        assert!(!ok);
        assert_eq!(controller.opcodes(), &[DOWNLOAD_MINIDRIVER.0]);
        assert_eq!(logs, [log("minidriver", "refused")]);
    }

    #[test]
    fn refused_ram_record_never_reaches_launch_record() {
        let mut controller = Scripted::new(Some(WRITE_RAM));
        let (ok, logs) = run(&mut controller, &IMAGE);
        assert!(!ok);
        assert!(!controller.opcodes().contains(&LAUNCH_RAM.0));
        assert_eq!(logs.last(), Some(&log("ram", "refused")));
    }

    #[test]
    fn missing_launch_record_sends_no_ram_record() {
        let mut controller = Scripted::new(None);
        let (ok, logs) = run(&mut controller, &IMAGE[..7]);
        assert!(!ok);
        assert_eq!(controller.opcodes(), &[DOWNLOAD_MINIDRIVER.0]);
        assert_eq!(logs.last(), Some(&log("launch", "no launch record")));
    }

    #[test]
    fn refused_reset_fails_setup() {
        let mut controller = Scripted::new(Some(command::RESET));
        let (ok, logs) = run(&mut controller, &IMAGE);
        assert!(!ok);
        assert_eq!(logs.last(), Some(&log("reset", "refused")));
    }

    #[test]
    fn missing_patch_falls_back_to_rom_firmware_without_commands() {
        let mut controller = Scripted::new(None);
        let (ok, logs) = run_patch(&mut controller, Err("not installed"));
        assert!(ok);
        assert!(controller.opcodes().is_empty());
        assert_eq!(
            logs,
            [log("patch", "not installed"), log("firmware", "rom only")]
        );
    }
}
