//! A device tree interrupt, waited on through a wait object. The line is level triggered: it stays
//! asserted until the status bits behind it are cleared, so a completion that lands before the wait
//! is seen at once.

#![cfg_attr(not(test), no_std)]

use artery_abi::wait::{
    CapabilityHandle, WAIT_SOURCE_INTERRUPT, WAIT_TRIGGER_LEVEL, WaitRegistration,
};
use artery_program::Kernel;

/// The interrupt capability and the wait object it is registered on. Both are owned by the driver
/// that opened them.
pub struct Interrupt {
    pub interrupt: CapabilityHandle,
    pub wait: CapabilityHandle,
}

impl Interrupt {
    /// Opens the interrupt the authority names and registers it on a new wait object. Returns
    /// `None` when the kernel refuses either step.
    pub fn open(kernel: &mut Kernel, authority: &CapabilityHandle) -> Option<Self> {
        let mut interrupt = CapabilityHandle::empty();
        let mut wait = CapabilityHandle::empty();
        if kernel
            .device_tree_interrupt_open(authority, &mut interrupt)
            .status
            != 0
            || kernel.wait_create(&mut wait).status != 0
        {
            return None;
        }
        let registration = WaitRegistration {
            wait,
            subject: interrupt,
            key: 0,
            trigger: WAIT_TRIGGER_LEVEL,
            source: WAIT_SOURCE_INTERRUPT,
        };
        (kernel.wait_register(&registration).status == 0).then_some(Self { interrupt, wait })
    }
}
