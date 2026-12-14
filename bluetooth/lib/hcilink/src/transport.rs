/// Why a transfer did not complete. Each driver maps its bus errors onto these three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Stalled,
    Timeout,
    Disconnected,
}

/// The HCI byte pipes of one controller. Invariant: a method returns `Fault::Timeout` only when no
/// data arrived in its window, so the caller may retry without losing a packet.
pub trait Transport {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_event(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault>;
    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_acl(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault>;
    fn pause(&mut self, milliseconds: u32);
    fn now_ms(&mut self) -> u64;
}
