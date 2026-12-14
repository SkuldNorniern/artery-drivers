/// Why the driver will not bring the microSD host up. Each variant is a fact the driver does not
/// have, and is logged as a single line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The clock gates feeding the MSDC host are not granted to this driver.
    ClockGatesNotGranted,
    /// The card supply rail is not known to be on, so the card stays unpowered.
    CardPowerNotProven,
}

impl Refusal {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::ClockGatesNotGranted => "clock gates not granted",
            Self::CardPowerNotProven => "card power not proven",
        }
    }
}
