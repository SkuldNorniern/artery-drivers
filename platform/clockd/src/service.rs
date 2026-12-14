use clockproto::{Op, Request, Status};

use crate::client::slot_of_badge;
use crate::gates::{Gate, find};

/// Decides one request from one endpoint. The badge is the kernel's stamp of the client, and the
/// bytes are the request. The answer names no register: only a gate with proven facts is ever
/// reported as touchable, and no gate is touched by this function.
pub fn answer(gates: &[Gate], badge: u64, bytes: &[u8]) -> Status {
    if slot_of_badge(badge).is_none() {
        return Status::ClientUnknown;
    }
    let Some(request) = Request::decode(bytes) else {
        return Status::Malformed;
    };
    let Some(gate) = find(gates, request.bank, request.index) else {
        return Status::UnknownGate;
    };
    match (request.op, gate.facts) {
        (Op::Query, Some(_)) => Status::Ok,
        (Op::Query | Op::Enable | Op::Disable, None) => Status::NotProven,
        (Op::Enable | Op::Disable, Some(_)) => Status::WindowNotGranted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gates::{GATES, RegisterFacts};
    use clockproto::Bank;

    const PROVEN: &[Gate] = &[Gate {
        bank: Bank::PericfgAo,
        index: 21,
        name: "peraop_ssusb0_frmcnt",
        facts: Some(RegisterFacts {
            set: 0x2c,
            clear: 0x30,
            status: 0x14,
            bit: 4,
        }),
    }];

    fn request(op: Op, bank: Bank, index: u16) -> [u8; 4] {
        Request { op, bank, index }.encode()
    }

    #[test]
    fn a_request_from_a_client_without_a_badge_is_refused_before_it_is_read() {
        let bytes = request(Op::Enable, Bank::Topckgen, 239);
        assert_eq!(answer(GATES, 0, &bytes), Status::ClientUnknown);
        assert_eq!(answer(GATES, 0, &[9]), Status::ClientUnknown);
    }

    #[test]
    fn an_unknown_gate_is_refused_as_unknown() {
        let bytes = request(Op::Enable, Bank::Topckgen, 999);
        assert_eq!(answer(GATES, 1, &bytes), Status::UnknownGate);
    }

    #[test]
    fn a_gate_without_proven_facts_is_never_enabled_disabled_or_reported_proven() {
        for op in [Op::Query, Op::Enable, Op::Disable] {
            let bytes = request(op, Bank::Topckgen, 239);
            assert_eq!(answer(GATES, 1, &bytes), Status::NotProven);
        }
    }

    #[test]
    fn a_proven_gate_is_reported_proven_but_not_written_without_a_window() {
        assert_eq!(
            answer(PROVEN, 1, &request(Op::Query, Bank::PericfgAo, 21)),
            Status::Ok
        );
        assert_eq!(
            answer(PROVEN, 1, &request(Op::Enable, Bank::PericfgAo, 21)),
            Status::WindowNotGranted
        );
    }

    #[test]
    fn bytes_that_are_not_a_request_are_refused_as_malformed() {
        assert_eq!(answer(GATES, 1, &[1, 1, 239]), Status::Malformed);
    }
}
