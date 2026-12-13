use crate::master::Bus;
use crate::regmap::{self, UNVERIFIED_REASON};
use spmiproto::{Request, Status};

/// The SPMI master on the board. It refuses to start while the register map is unverified, and it
/// transfers nothing until the sequence for that map is written.
pub struct HardwareBus;

impl Bus for HardwareBus {
    fn probe(&mut self) -> Result<(), &'static str> {
        match regmap::MAP {
            Some(_) => Ok(()),
            None => Err(UNVERIFIED_REASON),
        }
    }

    fn transfer(
        &mut self,
        _slave: u8,
        _request: &Request<'_>,
        _out: &mut [u8],
    ) -> Result<usize, Status> {
        Err(Status::Unverified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_board_master_refuses_to_start_while_its_register_map_is_unverified() {
        assert_eq!(HardwareBus.probe(), Err(UNVERIFIED_REASON));
    }
}
