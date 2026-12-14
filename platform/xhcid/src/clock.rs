//! The clock request path. xhcid holds no clock register: it asks clockd to enable each gate the
//! bring-up needs, and every answer other than `Ok` is a refusal. A silent clockd is a refusal too.

use clockproto::{Bank, Op, REPLY_BYTES, Request, Status};

use crate::dt;
use crate::ippc::ClockGate;

/// A gate xhcid needs, named by the bank and index the MTU3 node gives it in the device tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    pub name: &'static str,
    pub bank: Bank,
    pub index: u16,
}

pub const GATES: [Gate; 3] = [
    Gate {
        name: "sys_ck",
        bank: Bank::Topckgen,
        index: dt::TOPCKGEN_SYS_CLOCK,
    },
    Gate {
        name: "host_ck",
        bank: Bank::Topckgen,
        index: dt::TOPCKGEN_HOST_CLOCK,
    },
    Gate {
        name: "frmcnt_ck",
        bank: Bank::PericfgAo,
        index: dt::PERICFG_FRMCNT_CLOCK,
    },
];

/// What clockd answered for one gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Enabled,
    Refused(Status),
    Silent,
}

impl Answer {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Refused(status) => status.reason(),
            Self::Silent => "no answer from clockd",
        }
    }
}

/// The channel to clockd. `exchange` sends one request and writes the reply into `reply`. It
/// returns the reply length, or `None` when the channel failed or no reply came within its bound.
pub trait Endpoint {
    fn exchange(&mut self, request: &[u8], reply: &mut [u8]) -> Option<usize>;
}

pub fn enable<E: Endpoint>(endpoint: &mut E, gate: &Gate) -> Answer {
    let request = Request {
        op: Op::Enable,
        bank: gate.bank,
        index: gate.index,
    }
    .encode();
    let mut reply = [0u8; REPLY_BYTES];
    if endpoint.exchange(&request, &mut reply) != Some(REPLY_BYTES) {
        return Answer::Silent;
    }
    match Status::from_code(reply[0]) {
        Some(Status::Ok) => Answer::Enabled,
        Some(status) => Answer::Refused(status),
        None => Answer::Silent,
    }
}

/// The clock state the bring-up sees: proven only when clockd enabled every gate.
pub fn state(answers: &[Answer]) -> ClockGate {
    if answers.iter().all(|answer| *answer == Answer::Enabled) {
        ClockGate::Proven
    } else {
        ClockGate::NotProven
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scripted {
        reply: Option<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Endpoint for Scripted {
        fn exchange(&mut self, request: &[u8], reply: &mut [u8]) -> Option<usize> {
            self.sent = request.to_vec();
            let bytes = self.reply.clone()?;
            let copied = bytes.len().min(reply.len());
            reply[..copied].copy_from_slice(&bytes[..copied]);
            Some(bytes.len())
        }
    }

    fn scripted(reply: Option<Vec<u8>>) -> Scripted {
        Scripted {
            reply,
            sent: Vec::new(),
        }
    }

    #[test]
    fn the_gates_are_the_clock_indices_the_mtu3_node_names() {
        let names: Vec<(&str, Bank, u16)> = GATES
            .iter()
            .map(|gate| (gate.name, gate.bank, gate.index))
            .collect();
        assert_eq!(
            names,
            [
                ("sys_ck", Bank::Topckgen, 239),
                ("host_ck", Bank::Topckgen, 240),
                ("frmcnt_ck", Bank::PericfgAo, 21),
            ]
        );
    }

    #[test]
    fn enable_names_the_gate_by_its_bank_and_index() {
        let mut endpoint = scripted(Some(vec![Status::Ok as u8]));
        enable(&mut endpoint, &GATES[1]);
        let expected = Request {
            op: Op::Enable,
            bank: Bank::Topckgen,
            index: 240,
        }
        .encode();
        assert_eq!(endpoint.sent, expected);
    }

    #[test]
    fn only_an_ok_reply_counts_as_an_enabled_gate() {
        let mut endpoint = scripted(Some(vec![Status::Ok as u8]));
        assert_eq!(enable(&mut endpoint, &GATES[0]), Answer::Enabled);
    }

    #[test]
    fn a_refusal_from_clockd_is_reported_as_that_refusal() {
        let mut endpoint = scripted(Some(vec![Status::NotProven as u8]));
        assert_eq!(
            enable(&mut endpoint, &GATES[0]),
            Answer::Refused(Status::NotProven)
        );
    }

    #[test]
    fn a_missing_or_unreadable_reply_is_never_read_as_an_enabled_gate() {
        let mut silent = scripted(None);
        assert_eq!(enable(&mut silent, &GATES[0]), Answer::Silent);
        let mut unknown_code = scripted(Some(vec![0xee]));
        assert_eq!(enable(&mut unknown_code, &GATES[0]), Answer::Silent);
        let mut long = scripted(Some(vec![0, 0]));
        assert_eq!(enable(&mut long, &GATES[0]), Answer::Silent);
    }

    #[test]
    fn the_clock_is_proven_only_when_every_gate_is_enabled() {
        assert_eq!(
            state(&[Answer::Enabled, Answer::Enabled, Answer::Enabled]),
            ClockGate::Proven
        );
        assert_eq!(
            state(&[
                Answer::Enabled,
                Answer::Refused(Status::NotProven),
                Answer::Enabled
            ]),
            ClockGate::NotProven
        );
        assert_eq!(
            state(&[Answer::Enabled, Answer::Enabled, Answer::Silent]),
            ClockGate::NotProven
        );
    }
}
