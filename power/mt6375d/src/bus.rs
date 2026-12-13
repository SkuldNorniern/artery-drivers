//! The MT6375 register space. A register address is `page << 8 | offset`. Each page is served by
//! one of six I2C clients, and the page selects the client. Page 0 is the TCPC, page 1 the main
//! block with the charger.

/// Client address of each page, in page order.
pub const PAGE_CLIENTS: [u8; 6] = [0x4e, 0x34, 0x1a, 0x4a, 0x64, 0x3f];

/// Reads one register range from a client: write the offset, then read `out.len()` bytes.
pub trait Bus {
    type Error;

    fn read(&mut self, client: u8, offset: u8, out: &mut [u8]) -> Result<(), Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault<E> {
    /// The page has no client, so no bus transfer was started.
    Page(u8),
    Bus(E),
}

/// Reads `out.len()` bytes at the register address `register`. The whole range must sit on one
/// page, which the caller guarantees by reading one register at a time.
pub fn read<B: Bus>(bus: &mut B, register: u16, out: &mut [u8]) -> Result<(), Fault<B::Error>> {
    let page = (register >> 8) as u8;
    let client = *PAGE_CLIENTS
        .get(usize::from(page))
        .ok_or(Fault::Page(page))?;
    bus.read(client, register as u8, out).map_err(Fault::Bus)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Recorder(Vec<(u8, u8)>);

    impl Bus for Recorder {
        type Error = ();

        fn read(&mut self, client: u8, offset: u8, out: &mut [u8]) -> Result<(), ()> {
            self.0.push((client, offset));
            out.fill(0);
            Ok(())
        }
    }

    #[test]
    fn a_register_address_selects_the_client_of_its_page() {
        let mut bus = Recorder(Vec::new());
        let mut out = [0u8; 1];
        read(&mut bus, 0x0100, &mut out).expect("page 1");
        read(&mut bus, 0x001d, &mut out).expect("page 0");
        assert_eq!(bus.0, vec![(0x34, 0x00), (0x4e, 0x1d)]);
    }

    #[test]
    fn a_page_without_a_client_starts_no_transfer() {
        let mut bus = Recorder(Vec::new());
        let mut out = [0u8; 1];
        assert_eq!(read(&mut bus, 0xf200, &mut out), Err(Fault::Page(0xf2)));
        assert!(bus.0.is_empty());
    }
}
