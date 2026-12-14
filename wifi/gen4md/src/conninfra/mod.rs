//! Power-on order of the conninfra block that the Wi-Fi core sits on.
//!
//! Invariant: the steps run in `ORDER`, and a failed start undoes the completed steps in reverse,
//! so no rail or clock is left on by a start that did not finish. The owner of this block is the
//! only caller of `power_on` (design note D-W2).

/// One step of the sequence. The order is the order of the design note, section 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Rails,
    Dcxo,
    TcxoSet,
    PowerDomain,
    Sip,
    ADieCheck,
}

pub const ORDER: [Step; 6] = [
    Step::Rails,
    Step::Dcxo,
    Step::TcxoSet,
    Step::PowerDomain,
    Step::Sip,
    Step::ADieCheck,
];

/// Why a step did not complete. `Unproven` names the open gap of the design note, so a refusal
/// says which fact is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Unproven(&'static str),
    Timeout,
    Bus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed {
    pub step: Step,
    pub fault: Fault,
}

/// The hardware behind each step. `revert` is called only for steps that `apply` completed.
pub trait Power {
    fn apply(&mut self, step: Step) -> Result<(), Fault>;
    fn revert(&mut self, step: Step);
}

pub fn power_on<P: Power>(port: &mut P) -> Result<(), Failed> {
    for (done, step) in ORDER.iter().enumerate() {
        if let Err(fault) = port.apply(*step) {
            for completed in ORDER[..done].iter().rev() {
                port.revert(*completed);
            }
            return Err(Failed { step: *step, fault });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Log {
        events: Vec<(Step, bool)>,
        fail_at: Option<Step>,
    }

    impl Power for Log {
        fn apply(&mut self, step: Step) -> Result<(), Fault> {
            self.events.push((step, true));
            if self.fail_at == Some(step) {
                Err(Fault::Unproven("G-W4"))
            } else {
                Ok(())
            }
        }

        fn revert(&mut self, step: Step) {
            self.events.push((step, false));
        }
    }

    // Rule: a clean start applies every step once, in the hardware order of the design note.
    #[test]
    fn start_applies_steps_in_hardware_order() {
        let mut log = Log {
            events: Vec::new(),
            fail_at: None,
        };
        assert_eq!(power_on(&mut log), Ok(()));
        let applied: Vec<Step> = log.events.iter().map(|(step, _)| *step).collect();
        assert_eq!(applied, ORDER.to_vec());
        assert!(log.events.iter().all(|(_, forward)| *forward));
    }

    // Rule: a step that fails is not reverted, and every step before it is reverted in reverse order.
    // A rail left on after a failed start is the defect this guards against.
    #[test]
    fn failed_start_reverts_completed_steps_in_reverse_and_not_the_failed_one() {
        let mut log = Log {
            events: Vec::new(),
            fail_at: Some(Step::PowerDomain),
        };
        let result = power_on(&mut log);
        assert_eq!(
            result,
            Err(Failed {
                step: Step::PowerDomain,
                fault: Fault::Unproven("G-W4"),
            })
        );
        let reverted: Vec<Step> = log
            .events
            .iter()
            .filter(|(_, forward)| !*forward)
            .map(|(step, _)| *step)
            .collect();
        assert_eq!(reverted, vec![Step::TcxoSet, Step::Dcxo, Step::Rails]);
        assert!(
            !log.events
                .iter()
                .any(|(step, forward)| !*forward && *step == Step::PowerDomain)
        );
    }

    // Rule: the first step failing reverts nothing, since no step has completed.
    #[test]
    fn first_step_failure_reverts_nothing() {
        let mut log = Log {
            events: Vec::new(),
            fail_at: Some(Step::Rails),
        };
        assert!(power_on(&mut log).is_err());
        assert_eq!(log.events, vec![(Step::Rails, true)]);
    }
}
