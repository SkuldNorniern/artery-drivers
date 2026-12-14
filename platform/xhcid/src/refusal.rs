/// Why the driver will not bring the controller up. Each variant is a fact the driver does not have
/// or a step it could not complete, and is logged as a single line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// clockd did not enable every clock gate the controller needs.
    ClockGatesNotProven,
    /// The PHY bring-up sequence and its calibration are not decoded.
    PhyInitNotDecoded,
    /// The decisions pass, but the register windows are not granted to this driver.
    WindowNotGranted,
    /// The MTU3 `dr_mode` is not one of the four values the stock driver recognises.
    ModeUnresolved,
    /// The IPPC power state for host operation is not in the decoded facts.
    HostPowerStateNotDecoded,
    /// The register window refused an access.
    WindowRefused,
    /// The IPPC power status did not reach the expected value within the bound.
    PowerStateTimeout,
    /// The controller did not report halted after the run bit was cleared.
    NotHalted,
    /// The host controller reset bit or the not-ready bit did not clear within the bound.
    ResetTimeout,
    /// A register the driver must touch lies outside the declared window.
    WindowTooSmall,
    /// The port number is outside the range the controller declares.
    PortOutOfRange,
}

impl Refusal {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::ClockGatesNotProven => "clock gates not enabled by clockd",
            Self::PhyInitNotDecoded => "PHY init not decoded",
            Self::WindowNotGranted => "register windows not granted to this driver",
            Self::ModeUnresolved => "MTU3 dr_mode unresolved",
            Self::HostPowerStateNotDecoded => "IPPC host power state not decoded",
            Self::WindowRefused => "register window refused an access",
            Self::PowerStateTimeout => "IPPC power status did not settle",
            Self::NotHalted => "xHCI did not halt after run/stop was cleared",
            Self::ResetTimeout => "xHCI reset did not complete",
            Self::WindowTooSmall => "xHCI register layout exceeds the declared window",
            Self::PortOutOfRange => "port number outside the controller's port count",
        }
    }
}
