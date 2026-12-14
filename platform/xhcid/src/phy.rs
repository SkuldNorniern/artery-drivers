//! The PHY bring-up of the MT6897 USB2 and USB3 ports. The `phy-mtk-xsphy` init sequence and the
//! eFuse calibration it applies are not decoded, and this step refuses with that fact.

use crate::refusal::Refusal;

pub fn check() -> Result<(), Refusal> {
    Err(Refusal::PhyInitNotDecoded)
}
