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

/// Opens the interrupt the authority names into `interrupt`. False when the kernel refuses.
pub fn open(
    kernel: &mut Kernel,
    authority: &CapabilityHandle,
    interrupt: &mut CapabilityHandle,
) -> bool {
    kernel
        .device_tree_interrupt_open(authority, interrupt)
        .status
        == 0
}

/// Registers `interrupt` on `wait` under `key`. A driver that waits on several lines shares one
/// wait object and gives each line its own key, so a wake reports which line asserted.
pub fn register(
    kernel: &mut Kernel,
    wait: &CapabilityHandle,
    interrupt: CapabilityHandle,
    key: u64,
) -> bool {
    let registration = WaitRegistration {
        wait: *wait,
        subject: interrupt,
        key,
        trigger: WAIT_TRIGGER_LEVEL,
        source: WAIT_SOURCE_INTERRUPT,
    };
    kernel.wait_register(&registration).status == 0
}

impl Interrupt {
    /// Opens the interrupt the authority names and registers it on a new wait object under key 0.
    /// Returns `None` when the kernel refuses either step.
    pub fn open(kernel: &mut Kernel, authority: &CapabilityHandle) -> Option<Self> {
        let mut interrupt = CapabilityHandle::empty();
        let mut wait = CapabilityHandle::empty();
        if !open(kernel, authority, &mut interrupt)
            || kernel.wait_create(&mut wait).status != 0
            || !register(kernel, &wait, interrupt, 0)
        {
            return None;
        }
        Some(Self { interrupt, wait })
    }
}
