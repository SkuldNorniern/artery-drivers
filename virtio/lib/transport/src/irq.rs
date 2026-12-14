use artery_abi::capability::CAPABILITY_DT_IRQ_1;
use artery_abi::time::KernelClockInfo;
use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_STATUS_READY, WAIT_TRIGGER_LEVEL, WaitEvent,
    WaitRegistration,
};
use artery_program::{Kernel, exit, require};
use artery_syscall::syscall::{SyscallTransport, UserKernelBridge};

const KEY: u64 = 1;
const LIMIT_NS: u64 = 5_000_000_000;

pub struct Completions {
    interrupt: CapabilityHandle,
    wait: CapabilityHandle,
}

impl Completions {
    pub fn open(kernel: &mut Kernel, function: &CapabilityHandle) -> Option<Self> {
        let mut interrupt = CapabilityHandle::empty();
        if kernel.pci_interrupt(function, &mut interrupt).status != 0 {
            return None;
        }
        Self::on(kernel, interrupt)
    }

    /// Opens the interrupt a device-tree virtio device names as `dt-irq-1`.
    pub fn open_device_tree(kernel: &mut Kernel) -> Option<Self> {
        let authority = require(kernel, CAPABILITY_DT_IRQ_1);
        let mut interrupt = CapabilityHandle::empty();
        if kernel
            .device_tree_interrupt_open(&authority, &mut interrupt)
            .status
            != 0
        {
            return None;
        }
        Self::on(kernel, interrupt)
    }

    /// Waits on an interrupt the caller already holds, such as a device-tree interrupt.
    pub fn on(kernel: &mut Kernel, interrupt: CapabilityHandle) -> Option<Self> {
        let mut wait = CapabilityHandle::empty();
        if kernel.wait_create(&mut wait).status != 0 {
            return None;
        }
        let registration = WaitRegistration {
            wait,
            subject: interrupt,
            key: KEY,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_INTERRUPT,
        };
        (kernel.wait_register(&registration).status == 0).then_some(Self { interrupt, wait })
    }

    pub fn until<T: SyscallTransport>(
        &self,
        kernel: &mut UserKernelBridge<T>,
        done: impl FnMut() -> bool,
        settle: impl FnMut(),
    ) -> bool {
        self.until_within(kernel, LIMIT_NS, done, settle)
    }

    /// Like `until`, but gives up after `limit_ns` instead of the default limit.
    pub fn until_within<T: SyscallTransport>(
        &self,
        kernel: &mut UserKernelBridge<T>,
        limit_ns: u64,
        mut done: impl FnMut() -> bool,
        mut settle: impl FnMut(),
    ) -> bool {
        let Some(start) = monotonic_ns(kernel) else {
            return done();
        };
        loop {
            if done() {
                return true;
            }
            let Some(now) = monotonic_ns(kernel) else {
                return false;
            };
            let remaining = limit_ns.saturating_sub(now.saturating_sub(start));
            if remaining == 0 {
                return false;
            }
            let mut events = [WaitEvent::empty(); 2];
            let _ = kernel.wait_ns(
                &self.wait,
                &mut events,
                i64::try_from(remaining).unwrap_or(i64::MAX),
            );
            if events
                .iter()
                .any(|event| event.key == KEY && event.status == WAIT_STATUS_READY)
            {
                if kernel.interrupt_function_gone(&self.interrupt) {
                    exit(kernel, 0);
                }
                settle();
            }
        }
    }
}

pub fn monotonic_ns<T: SyscallTransport>(kernel: &mut UserKernelBridge<T>) -> Option<u64> {
    let mut clock = KernelClockInfo::zeroed();
    (kernel.clock_uptime(&raw mut clock).status == 0).then_some(clock.monotonic_ns)
}

#[cfg(test)]
mod tests {
    use super::{Completions, KEY, LIMIT_NS};
    use artery_abi::syscall::{SYS_CLOCK_UPTIME, SYS_WAIT, SyscallReply, SyscallRequest};
    use artery_abi::time::KernelClockInfo;
    use artery_abi::wait::{CapabilityHandle, WAIT_STATUS_READY, WaitEvent};
    use artery_syscall::syscall::{SyscallTransport, UserKernelBridge};

    struct SpuriousWakes {
        now: u64,
        step: u64,
    }

    impl SyscallTransport for SpuriousWakes {
        fn invoke(&mut self, request: &SyscallRequest) -> SyscallReply {
            match request.number {
                SYS_CLOCK_UPTIME => {
                    let mut clock = KernelClockInfo::zeroed();
                    clock.monotonic_ns = self.now;
                    // SAFETY: arg0 is the address of the caller's `KernelClockInfo`.
                    unsafe { (request.arg0 as *mut KernelClockInfo).write(clock) };
                    SyscallReply::ok(0)
                }
                SYS_WAIT => {
                    self.now += self.step;
                    let mut event = WaitEvent::empty();
                    event.key = KEY;
                    event.status = WAIT_STATUS_READY;
                    // SAFETY: arg2 is the address of the caller's event array, one entry or more.
                    unsafe { (request.arg2 as *mut WaitEvent).write(event) };
                    SyscallReply::ok(1)
                }
                _ => SyscallReply::ok(0),
            }
        }
    }

    fn completions() -> Completions {
        Completions {
            interrupt: CapabilityHandle::empty(),
            wait: CapabilityHandle::empty(),
        }
    }

    #[test]
    fn wakes_that_finish_nothing_do_not_shorten_the_deadline() {
        let mut kernel = UserKernelBridge::new(SpuriousWakes {
            now: 1,
            step: 1_000_000,
        });
        let mut asked = 0u64;
        let answered = completions().until(
            &mut kernel,
            || {
                asked += 1;
                false
            },
            || {},
        );
        assert!(!answered);
        assert!(asked > 1000, "gave up after {asked} wakes");
        assert!(kernel.into_transport().now >= LIMIT_NS);
    }
}
