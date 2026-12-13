//! One pass over the registers the driver reports. Every read goes through `bus::read`, so the
//! client each register belongs to is decided in one place.

use crate::bus::{self, Bus, Fault};
use crate::decode::{self, Attachment};

const CHIP_ID: u16 = 0x0100;
const TCPC_CC_STATUS: u16 = 0x001d;
const TCPC_VBUS_VOLTAGE: u16 = 0x0070;
const TCPC_VENDOR_STATUS: u16 = 0x009f;
const TCPC_VENDOR_ID: u16 = 0x0000;
const TCPC_PRODUCT_ID: u16 = 0x0002;
const CHG_IC_STAT: u16 = 0x0134;
const CHG_PORT_STAT: u16 = 0x0151;
const CHG_ST_PWR_RDY: u16 = 0x01e0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub chip_revision: Option<u8>,
    pub tcpc: bool,
    pub cc1: u8,
    pub cc2: u8,
    pub attachment: Attachment,
    pub vbus_mv: u32,
    pub vendor_status: u8,
    pub power_ready: bool,
    pub ic_state: u8,
    pub port_type: u8,
}

fn byte<B: Bus>(bus: &mut B, register: u16) -> Result<u8, Fault<B::Error>> {
    let mut out = [0u8; 1];
    bus::read(bus, register, &mut out)?;
    Ok(out[0])
}

fn word<B: Bus>(bus: &mut B, register: u16) -> Result<u16, Fault<B::Error>> {
    let mut out = [0u8; 2];
    bus::read(bus, register, &mut out)?;
    Ok(u16::from_le_bytes(out))
}

pub fn sample<B: Bus>(bus: &mut B) -> Result<Sample, Fault<B::Error>> {
    let chip_revision = decode::chip_revision(byte(bus, CHIP_ID)?);
    let tcpc = decode::is_tcpc(word(bus, TCPC_VENDOR_ID)?, word(bus, TCPC_PRODUCT_ID)?);
    let (cc1, cc2) = decode::cc_pair(byte(bus, TCPC_CC_STATUS)?);
    Ok(Sample {
        chip_revision,
        tcpc,
        cc1,
        cc2,
        attachment: decode::attachment(cc1, cc2),
        vbus_mv: decode::vbus_mv(word(bus, TCPC_VBUS_VOLTAGE)?),
        vendor_status: byte(bus, TCPC_VENDOR_STATUS)?,
        power_ready: decode::power_ready(byte(bus, CHG_ST_PWR_RDY)?),
        ic_state: decode::ic_state(byte(bus, CHG_IC_STAT)?),
        port_type: decode::port_type(byte(bus, CHG_PORT_STAT)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Bytes held per (client, offset). A read of anything not held fails the test.
    #[derive(Default)]
    struct Chip {
        held: HashMap<(u8, u8), Vec<u8>>,
        reads: Vec<(u8, u8)>,
    }

    impl Chip {
        fn hold(&mut self, client: u8, offset: u8, bytes: &[u8]) {
            self.held.insert((client, offset), bytes.to_vec());
        }
    }

    impl Bus for Chip {
        type Error = ();

        fn read(&mut self, client: u8, offset: u8, out: &mut [u8]) -> Result<(), ()> {
            self.reads.push((client, offset));
            let bytes = self.held.get(&(client, offset)).ok_or(())?;
            out.copy_from_slice(&bytes[..out.len()]);
            Ok(())
        }
    }

    fn attached_chip() -> Chip {
        let mut chip = Chip::default();
        chip.hold(0x34, 0x00, &[0x73]);
        chip.hold(0x4e, 0x00, &[0xcf, 0x29]);
        chip.hold(0x4e, 0x02, &[0x75, 0x63]);
        chip.hold(0x4e, 0x1d, &[0b0000_0100]);
        chip.hold(0x4e, 0x70, &[0x00, 0x01]);
        chip.hold(0x4e, 0x9f, &[0x22]);
        chip.hold(0x34, 0xe0, &[0x01]);
        chip.hold(0x34, 0x34, &[0x03]);
        chip.hold(0x34, 0x51, &[0x04]);
        chip
    }

    #[test]
    fn a_sample_reads_each_register_from_the_client_of_its_page() {
        let mut chip = attached_chip();
        let sample = sample(&mut chip).expect("every register is held");
        assert!(chip.reads.contains(&(0x4e, 0x1d)));
        assert!(chip.reads.contains(&(0x4e, 0x70)));
        assert!(chip.reads.contains(&(0x34, 0x34)));
        assert!(!chip.reads.contains(&(0x34, 0x1d)));
        assert_eq!(sample.chip_revision, Some(3));
        assert!(sample.tcpc);
        assert_eq!((sample.cc1, sample.cc2), (0, 1));
        assert_eq!(sample.attachment, Attachment::Flipped);
        assert_eq!(sample.vbus_mv, 6400);
        assert!(sample.power_ready);
    }

    #[test]
    fn a_register_the_chip_does_not_answer_fails_the_sample() {
        let mut chip = attached_chip();
        chip.held.remove(&(0x4e, 0x70));
        assert!(sample(&mut chip).is_err());
    }
}
