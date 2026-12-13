use spmiproto::{MAX_ACCESS_BYTES, Request, Status};

/// The slaves an SPMI bus addresses, ids 0 to 15.
pub const SLAVE_COUNT: u8 = 16;

/// The bus under the master. `probe` checks every fact the master depends on and names the first
/// one it cannot confirm; `transfer` runs one request on one slave.
pub trait Bus {
    fn probe(&mut self) -> Result<(), &'static str>;
    fn transfer(
        &mut self,
        slave: u8,
        request: &Request<'_>,
        out: &mut [u8],
    ) -> Result<usize, Status>;
}

/// The slave a badge names. The kernel stamps `slave + 1` (the manifest's `spmi-sid=N` gives
/// `N + 1`), so a zero badge names no slave and a badge past `SLAVE_COUNT` names none either.
pub const fn slave_of_badge(badge: u64) -> Option<u8> {
    if badge == 0 || badge > SLAVE_COUNT as u64 {
        return None;
    }
    Some((badge - 1) as u8)
}

pub struct Master<B: Bus> {
    bus: B,
    started: bool,
}

impl<B: Bus> Master<B> {
    pub const fn new(bus: B) -> Self {
        Self {
            bus,
            started: false,
        }
    }

    /// Confirms the bus before the first transfer. A master that did not start serves nothing.
    pub fn start(&mut self) -> Result<(), &'static str> {
        self.bus.probe()?;
        self.started = true;
        Ok(())
    }

    /// Runs one request for the slave the badge names and writes the data into `out`. The request
    /// carries no slave, so a client reaches only the slave its badge was stamped with.
    pub fn serve(
        &mut self,
        badge: u64,
        request: &Request<'_>,
        out: &mut [u8],
    ) -> Result<usize, Status> {
        if !self.started {
            return Err(Status::Unverified);
        }
        let Some(slave) = slave_of_badge(badge) else {
            return Err(Status::Refused);
        };
        if out.len() < MAX_ACCESS_BYTES {
            return Err(Status::Refused);
        }
        self.bus.transfer(slave, request, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spmiproto::Op;

    /// A bus that records the slave of each transfer and answers reads with the slave's id.
    struct FakeBus {
        verified: bool,
        touched: [u8; 8],
        count: usize,
    }

    impl FakeBus {
        const fn new(verified: bool) -> Self {
            Self {
                verified,
                touched: [0; 8],
                count: 0,
            }
        }

        fn slaves(&self) -> &[u8] {
            &self.touched[..self.count]
        }
    }

    impl Bus for FakeBus {
        fn probe(&mut self) -> Result<(), &'static str> {
            if self.verified {
                Ok(())
            } else {
                Err("fake window unverified")
            }
        }

        fn transfer(
            &mut self,
            slave: u8,
            request: &Request<'_>,
            out: &mut [u8],
        ) -> Result<usize, Status> {
            if self.count < self.touched.len() {
                self.touched[self.count] = slave;
                self.count += 1;
            }
            let length = usize::from(request.len);
            out[..length].fill(slave);
            Ok(length)
        }
    }

    fn read(addr: u16) -> Request<'static> {
        Request {
            op: Op::ReadReg,
            addr,
            len: 1,
            data: &[],
        }
    }

    #[test]
    fn a_client_badged_for_slave_four_never_reaches_slave_five() {
        let mut master = Master::new(FakeBus::new(true));
        master.start().expect("the fake window is verified");
        let mut out = [0u8; MAX_ACCESS_BYTES];
        for addr in 0..4 {
            let served = master.serve(5, &read(addr), &mut out);
            assert_eq!(served, Ok(1), "the client's own slave answers");
        }
        assert_eq!(
            master.bus.slaves(),
            &[4, 4, 4, 4],
            "every transfer used slave four"
        );
    }

    #[test]
    fn a_zero_or_out_of_range_badge_reaches_no_slave() {
        let mut master = Master::new(FakeBus::new(true));
        master.start().expect("the fake window is verified");
        let mut out = [0u8; MAX_ACCESS_BYTES];
        assert_eq!(master.serve(0, &read(0), &mut out), Err(Status::Refused));
        assert_eq!(master.serve(17, &read(0), &mut out), Err(Status::Refused));
        assert!(master.bus.slaves().is_empty(), "no transfer was issued");
    }

    #[test]
    fn a_master_whose_window_is_unverified_serves_no_request() {
        let mut master = Master::new(FakeBus::new(false));
        assert_eq!(master.start(), Err("fake window unverified"));
        let mut out = [0u8; MAX_ACCESS_BYTES];
        assert_eq!(master.serve(5, &read(0), &mut out), Err(Status::Unverified));
        assert!(master.bus.slaves().is_empty(), "no transfer was issued");
    }

    #[test]
    fn the_badge_names_slave_zero_as_badge_one() {
        assert_eq!(slave_of_badge(1), Some(0));
        assert_eq!(slave_of_badge(16), Some(15));
        assert_eq!(slave_of_badge(0), None);
        assert_eq!(slave_of_badge(17), None);
    }
}
