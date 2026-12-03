use rtlusb::bus::Registers;
use usbgrant::bus::Control;
use usbgrant::descriptor::{
    self, BulkPipes, CONFIGURATION_BYTES_MAX, bulk_pipes, read_configuration,
};

pub const SYS_CFG: u16 = 0x00F0;
const CLASS_VENDOR: u8 = 0xFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Descriptor(descriptor::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    pub pipes: BulkPipes,
    pub sys_cfg: u32,
}

pub fn probe<B: Control>(registers: &mut Registers<B>) -> Result<Probe, Error> {
    let mut buffer = [0u8; CONFIGURATION_BYTES_MAX];
    let length = read_configuration(&mut registers.bus, &mut buffer).map_err(Error::Descriptor)?;
    let pipes = bulk_pipes(&buffer[..length], Some(CLASS_VENDOR)).map_err(Error::Descriptor)?;
    if pipes.inbound_count() == 0 || pipes.outbound_count() == 0 {
        return Err(Error::Descriptor(descriptor::Error::NoBulk));
    }
    let sys_cfg = registers.get(SYS_CFG, 4).map_err(|_| Error::Transfer)?;
    Ok(Probe { pipes, sys_cfg })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;

    const BULK: u8 = 0x02;
    const INTERRUPT: u8 = 0x03;

    fn endpoint(address: u8, attributes: u8) -> [u8; 7] {
        [7, 5, address, attributes, 0x40, 0x00, 0]
    }

    fn interface(number: u8, alternate: u8, class: u8, endpoints: u8) -> [u8; 9] {
        [9, 4, number, alternate, endpoints, class, 0, 0, 0]
    }

    fn configuration(parts: &[&[u8]]) -> Vec<u8> {
        let body: Vec<u8> = parts.concat();
        let total = (body.len() + 9) as u16;
        let [low, high] = total.to_le_bytes();
        let mut out = vec![9, 2, low, high, 1, 1, 0, 0x80, 50];
        out.extend_from_slice(&body);
        out
    }

    fn wireless(bulk_in: &[u8], bulk_out: &[u8]) -> Vec<u8> {
        let mut parts: Vec<Vec<u8>> = Vec::new();
        parts.push(interface(0, 0, CLASS_VENDOR, 0).to_vec());
        for address in bulk_in.iter().chain(bulk_out) {
            parts.push(endpoint(*address, BULK).to_vec());
        }
        let slices: Vec<&[u8]> = parts.iter().map(|part| part.as_slice()).collect();
        configuration(&slices)
    }

    fn probed(configuration: Vec<u8>) -> Result<Probe, Error> {
        let mut device = Device {
            configuration,
            ..Device::default()
        };
        probe(&mut Registers::new(&mut device))
    }

    #[test]
    fn probe_takes_the_bulk_endpoints_of_the_vendor_interface() {
        let found = probed(wireless(&[0x81], &[0x02, 0x03])).expect("probe");
        assert_eq!(found.pipes.inbound_count(), 1);
        assert_eq!(found.pipes.outbound(1).map(|pipe| pipe.address), Some(0x03));
    }

    #[test]
    fn probe_ignores_endpoints_of_interfaces_ahead_of_the_vendor_one() {
        let storage = interface(0, 0, 0x08, 2);
        let vendor = interface(1, 0, CLASS_VENDOR, 2);
        let bytes = configuration(&[
            &storage,
            &endpoint(0x81, BULK),
            &endpoint(0x02, BULK),
            &vendor,
            &endpoint(0x83, BULK),
            &endpoint(0x04, BULK),
        ]);
        let found = probed(bytes).expect("probe");
        assert_eq!(found.pipes.inbound(0).map(|pipe| pipe.address), Some(0x83));
        assert_eq!(found.pipes.outbound(0).map(|pipe| pipe.address), Some(0x04));
    }

    #[test]
    fn probe_refuses_a_vendor_interface_without_a_bulk_out_pipe() {
        assert_eq!(
            probed(wireless(&[0x81], &[])),
            Err(Error::Descriptor(descriptor::Error::NoBulk))
        );
    }

    #[test]
    fn probe_does_not_count_interrupt_endpoints_as_bulk_pipes() {
        let head = interface(0, 0, CLASS_VENDOR, 3);
        let bytes = configuration(&[
            &head,
            &endpoint(0x81, BULK),
            &endpoint(0x82, INTERRUPT),
            &endpoint(0x02, BULK),
        ]);
        let found = probed(bytes).expect("probe");
        assert_eq!(found.pipes.inbound_count(), 1);
    }

    #[test]
    fn probe_refuses_a_descriptor_running_past_the_configuration() {
        let mut bytes = wireless(&[0x81], &[0x02]);
        let last = bytes.len() - 7;
        bytes[last] = 40;
        assert_eq!(
            probed(bytes),
            Err(Error::Descriptor(descriptor::Error::Malformed))
        );
    }
}
