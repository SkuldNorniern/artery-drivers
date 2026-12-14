//! The keyboard's attach state. The plug line is debounced: a level is committed once it has held
//! for `SETTLE_MS`. Nothing is committed while the line's polarity is unproven, so a keyboard is
//! never reported attached on a guess.

/// How long a level must hold before it is committed. A driver choice, not a measured value.
pub const SETTLE_MS: u32 = 1000;

/// The plug line's polarity is not measured on the board, so the driver has none.
pub const POLARITY: Option<Polarity> = None;
pub const POLARITY_REASON: &str = "the plug line polarity is not measured on this board";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polarity {
    LowIsAttached,
    HighIsAttached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Attached,
    /// The keyboard left the connector. The held keys are released by the caller.
    Detached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    PolarityUnproven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attach {
    polarity: Option<Polarity>,
    committed: Option<bool>,
    candidate: Option<(bool, u32)>,
}

impl Attach {
    pub const fn new(polarity: Option<Polarity>) -> Self {
        Self {
            polarity,
            committed: None,
            candidate: None,
        }
    }

    /// Takes one sample of the plug line at `now_ms`. A change is reported once, when the level it
    /// moved to has held for `SETTLE_MS`.
    pub fn observe(&mut self, level: Level, now_ms: u32) -> Result<Option<Change>, Refusal> {
        let polarity = self.polarity.ok_or(Refusal::PolarityUnproven)?;
        let attached = matches!(
            (polarity, level),
            (Polarity::LowIsAttached, Level::Low) | (Polarity::HighIsAttached, Level::High)
        );
        if self.committed == Some(attached) {
            self.candidate = None;
            return Ok(None);
        }
        let since = match self.candidate {
            Some((value, since)) if value == attached => since,
            _ => {
                self.candidate = Some((attached, now_ms));
                return Ok(None);
            }
        };
        if now_ms.wrapping_sub(since) < SETTLE_MS {
            return Ok(None);
        }
        self.committed = Some(attached);
        self.candidate = None;
        Ok(Some(if attached {
            Change::Attached
        } else {
            Change::Detached
        }))
    }

    /// Whether key reports are accepted. Only a committed attach accepts them.
    pub fn accepts_reports(&self) -> bool {
        self.committed == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unproven_polarity_commits_nothing_and_accepts_no_reports() {
        let mut attach = Attach::new(None);
        assert_eq!(
            attach.observe(Level::Low, 0),
            Err(Refusal::PolarityUnproven)
        );
        assert_eq!(
            attach.observe(Level::Low, SETTLE_MS * 4),
            Err(Refusal::PolarityUnproven)
        );
        assert!(!attach.accepts_reports());
    }

    #[test]
    fn a_level_is_committed_as_attached_only_after_it_has_held_for_the_settle_time() {
        let mut attach = Attach::new(Some(Polarity::LowIsAttached));
        assert_eq!(attach.observe(Level::Low, 0), Ok(None));
        assert_eq!(attach.observe(Level::Low, SETTLE_MS - 1), Ok(None));
        assert!(!attach.accepts_reports());
        assert_eq!(
            attach.observe(Level::Low, SETTLE_MS),
            Ok(Some(Change::Attached))
        );
        assert!(attach.accepts_reports());
        assert_eq!(attach.observe(Level::Low, SETTLE_MS + 1), Ok(None));
    }

    #[test]
    fn a_bounce_inside_the_settle_time_restarts_the_wait() {
        let mut attach = Attach::new(Some(Polarity::LowIsAttached));
        assert_eq!(attach.observe(Level::Low, 0), Ok(None));
        assert_eq!(attach.observe(Level::High, 500), Ok(None));
        assert_eq!(attach.observe(Level::Low, 900), Ok(None));
        assert_eq!(attach.observe(Level::Low, 1500), Ok(None));
        assert!(!attach.accepts_reports());
        assert_eq!(attach.observe(Level::Low, 1900), Ok(Some(Change::Attached)));
    }

    #[test]
    fn a_detach_is_reported_once_and_stops_the_reports() {
        let mut attach = Attach::new(Some(Polarity::HighIsAttached));
        assert_eq!(attach.observe(Level::High, 0), Ok(None));
        assert_eq!(
            attach.observe(Level::High, SETTLE_MS),
            Ok(Some(Change::Attached))
        );
        assert_eq!(attach.observe(Level::Low, SETTLE_MS + 1), Ok(None));
        assert_eq!(
            attach.observe(Level::Low, 2 * SETTLE_MS + 1),
            Ok(Some(Change::Detached))
        );
        assert!(!attach.accepts_reports());
        assert_eq!(attach.observe(Level::Low, 3 * SETTLE_MS), Ok(None));
    }
}
