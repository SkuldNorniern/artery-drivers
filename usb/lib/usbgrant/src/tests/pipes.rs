use crate::bus::{Control, Fault, Pipe, Pipes};

struct Late {
    ready_after: u32,
    polls: u32,
    awaits: u32,
    paused: u32,
}

impl Control for Late {
    fn control(&mut self, _: [u8; 8], _: &mut [u8]) -> Result<usize, Fault> {
        Err(Fault::Stalled)
    }

    fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
        Ok(())
    }

    fn pause(&mut self, _: u32) {
        self.paused += 1;
    }
}

impl Pipes for Late {
    fn send(&mut self, _: Pipe, _: &[u8]) -> Result<(), Fault> {
        Ok(())
    }

    fn await_completion(&mut self, _: u32) -> Result<u32, Fault> {
        self.awaits += 1;
        Ok(1)
    }

    fn submit_in(&mut self, _: Pipe, _: usize) -> Result<(), Fault> {
        Ok(())
    }

    fn collect_with(
        &mut self,
        _: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>> {
        self.polls += 1;
        if self.polls <= self.ready_after {
            return None;
        }
        deliver(&[7]);
        Some(Ok(1))
    }
}

#[test]
fn receive_waits_on_the_completion_source_instead_of_sleeping_between_polls() {
    let mut bus = Late {
        ready_after: 3,
        polls: 0,
        awaits: 0,
        paused: 0,
    };
    let mut out = [0u8; 4];
    assert_eq!(bus.receive(Pipe::interrupt(0x81), &mut out, 10), Ok(1));
    assert_eq!((out[0], bus.awaits, bus.paused), (7, 3, 0));
}

#[test]
fn receive_spends_its_timeout_in_completion_waits_and_then_reports_timeout() {
    let mut bus = Late {
        ready_after: u32::MAX,
        polls: 0,
        awaits: 0,
        paused: 0,
    };
    assert_eq!(
        bus.receive(Pipe::interrupt(0x81), &mut [0u8; 4], 5),
        Err(Fault::Timeout)
    );
    assert_eq!((bus.polls, bus.awaits), (6, 5));
}

#[test]
fn a_registration_refused_with_bad_handle_is_reported_as_not_bound_with_its_errno() {
    use crate::bus::{OpenError, registered};
    use artery_abi::errno as abi_errno;
    assert_eq!(registered(0), Ok(()));
    assert_eq!(
        registered(abi_errno::EBADF),
        Err(OpenError::NotBound(abi_errno::EBADF))
    );
    assert_eq!(
        registered(abi_errno::ENOMEM),
        Err(OpenError::Wait(abi_errno::ENOMEM))
    );
    assert_eq!(OpenError::NotBound(9).errno(), 9);
    assert_ne!(
        OpenError::NotBound(9).reason(),
        OpenError::Memory(12).reason()
    );
}
