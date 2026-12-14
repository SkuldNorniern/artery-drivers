//! PHY bring-up for the MT6897 USB2 and USB3 ports. The init sequence and eFuse calibration are not
//! implemented, so this step refuses.

use crate::refusal::Refusal;

pub fn check() -> Result<(), Refusal> {
    Err(Refusal::PhyInitNotDecoded)
}
