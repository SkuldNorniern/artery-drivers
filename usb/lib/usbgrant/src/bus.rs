use artery_abi::errno as abi_errno;
use artery_abi::usb::{TRANSFER_BULK, TRANSFER_CONTROL, TRANSFER_INTERRUPT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Stalled,
    Timeout,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    Memory(i32),
    Wait(i32),
    NotBound(i32),
}

impl OpenError {
    pub const fn errno(self) -> i32 {
        match self {
            Self::Memory(errno) | Self::Wait(errno) | Self::NotBound(errno) => errno,
        }
    }

    pub const fn reason(self) -> &'static [u8] {
        match self {
            Self::Memory(_) => b"usb transfer memory refused",
            Self::Wait(_) => b"usb wait object refused",
            Self::NotBound(_) => b"usb interface not bound to a device",
        }
    }
}

pub fn registered(errno: i32) -> Result<(), OpenError> {
    match errno {
        0 => Ok(()),
        abi_errno::EBADF => Err(OpenError::NotBound(errno)),
        _ => Err(OpenError::Wait(errno)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pipe {
    pub address: u8,
    pub transfer: u8,
}

impl Pipe {
    pub const fn kind(self) -> &'static str {
        match self.transfer {
            TRANSFER_CONTROL => "control",
            TRANSFER_INTERRUPT => "interrupt",
            _ => "bulk",
        }
    }

    pub const fn bulk(address: u8) -> Self {
        Self {
            address,
            transfer: TRANSFER_BULK,
        }
    }

    pub const fn interrupt(address: u8) -> Self {
        Self {
            address,
            transfer: TRANSFER_INTERRUPT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub pipe: Pipe,
    pub errno: i32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Failures {
    last: Option<Failure>,
}

impl Failures {
    pub fn record(&mut self, pipe: Pipe, errno: i32) -> Fault {
        self.last = Some(Failure { pipe, errno });
        if errno == abi_errno::EBADF {
            Fault::Disconnected
        } else {
            Fault::Stalled
        }
    }

    pub const fn last(&self) -> Option<Failure> {
        self.last
    }
}

pub trait Control {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault>;
    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault>;
    fn pause(&mut self, microseconds: u32);
}

impl<T: Control + ?Sized> Control for &mut T {
    fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
        (**self).control(setup, data)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> Result<(), Fault> {
        (**self).set_alternate(interface, alternate)
    }

    fn pause(&mut self, microseconds: u32) {
        (**self).pause(microseconds);
    }
}

pub trait Pipes: Control {
    fn send(&mut self, pipe: Pipe, data: &[u8]) -> Result<(), Fault>;
    fn submit_in(&mut self, pipe: Pipe, length: usize) -> Result<(), Fault>;
    fn collect_with(
        &mut self,
        pipe: Pipe,
        deliver: &mut dyn FnMut(&[u8]),
    ) -> Option<Result<usize, Fault>>;

    fn collect_in(&mut self, pipe: Pipe, out: &mut [u8]) -> Option<Result<usize, Fault>> {
        self.collect_with(pipe, &mut |bytes| {
            let count = bytes.len().min(out.len());
            out[..count].copy_from_slice(&bytes[..count]);
        })
    }

    fn await_completion(&mut self, _timeout_ms: u32) -> Result<u32, Fault> {
        self.pause(1000);
        Ok(1)
    }

    fn receive(&mut self, pipe: Pipe, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault> {
        self.submit_in(pipe, out.len())?;
        let mut remaining = timeout_ms;
        loop {
            if let Some(done) = self.collect_in(pipe, out) {
                return done;
            }
            if remaining == 0 {
                return Err(Fault::Timeout);
            }
            let spent = self.await_completion(remaining)?;
            remaining = remaining.saturating_sub(spent.max(1));
        }
    }
}

pub const fn setup(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    let [value_low, value_high] = value.to_le_bytes();
    let [index_low, index_high] = index.to_le_bytes();
    let [length_low, length_high] = length.to_le_bytes();
    [
        request_type,
        request,
        value_low,
        value_high,
        index_low,
        index_high,
        length_low,
        length_high,
    ]
}

#[cfg(test)]
mod tests {
    use super::{Control, Failure, Failures, Fault, OpenError, Pipe, Pipes, registered, setup};
    use artery_abi::errno as abi_errno;
    use artery_abi::usb::TRANSFER_CONTROL;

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
    fn registration_errno_ebadf_is_not_bound_and_other_errors_wait() {
        assert_eq!(registered(0), Ok(()));
        assert_eq!(
            registered(abi_errno::EBADF),
            Err(OpenError::NotBound(abi_errno::EBADF))
        );
        assert_eq!(
            registered(abi_errno::ENOMEM),
            Err(OpenError::Wait(abi_errno::ENOMEM))
        );
    }

    #[test]
    fn setup_packet_fields_are_little_endian_per_usb_2_0_setup_layout() {
        assert_eq!(
            setup(0xC0, 5, 0x1234, 0x0056, 0x0007),
            [0xC0, 5, 0x34, 0x12, 0x56, 0, 7, 0]
        );
    }

    #[test]
    fn a_refused_transfer_is_remembered_with_its_endpoint_kind_and_errno() {
        let mut failures = Failures::default();
        assert_eq!(failures.last(), None);
        assert_eq!(
            failures.record(Pipe::interrupt(0x81), abi_errno::EINVAL),
            Fault::Stalled
        );
        assert_eq!(
            failures.last(),
            Some(Failure {
                pipe: Pipe::interrupt(0x81),
                errno: abi_errno::EINVAL,
            })
        );
        assert_eq!(Pipe::interrupt(0x81).kind(), "interrupt");
    }

    #[test]
    fn a_later_failure_replaces_the_one_remembered_before_it() {
        let mut failures = Failures::default();
        failures.record(Pipe::bulk(0x82), abi_errno::EIO);
        failures.record(Pipe::interrupt(0x81), abi_errno::EINVAL);
        assert_eq!(
            failures.last(),
            Some(Failure {
                pipe: Pipe::interrupt(0x81),
                errno: abi_errno::EINVAL,
            })
        );
    }

    #[test]
    fn a_bad_handle_failure_disconnects_and_is_remembered_as_a_control_failure() {
        let mut failures = Failures::default();
        let control = Pipe {
            address: 0,
            transfer: TRANSFER_CONTROL,
        };
        assert_eq!(
            failures.record(control, abi_errno::EBADF),
            Fault::Disconnected
        );
        assert_eq!(
            failures.last(),
            Some(Failure {
                pipe: control,
                errno: abi_errno::EBADF,
            })
        );
        assert_eq!(control.kind(), "control");
    }
}
