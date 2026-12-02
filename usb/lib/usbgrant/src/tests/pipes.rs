use crate::bus::{Control, Fault, Pipe, Pipes};

struct Late {
    ready_after: u32,
    polls: u32,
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
fn receive_waits_for_a_late_transfer_within_its_timeout() {
    let mut bus = Late {
        ready_after: 3,
        polls: 0,
        paused: 0,
    };
    let mut out = [0u8; 4];
    assert_eq!(bus.receive(Pipe::bulk(0x81), &mut out, 10), Ok(1));
    assert_eq!((out[0], bus.paused), (7, 3));
}

#[test]
fn receive_times_out_when_nothing_arrives() {
    let mut bus = Late {
        ready_after: u32::MAX,
        polls: 0,
        paused: 0,
    };
    assert_eq!(
        bus.receive(Pipe::interrupt(0x81), &mut [0u8; 4], 5),
        Err(Fault::Timeout)
    );
    assert_eq!(bus.polls, 5);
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
