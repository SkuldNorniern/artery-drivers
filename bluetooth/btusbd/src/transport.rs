#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Stalled,
    Timeout,
    Disconnected,
}

pub trait Transport {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_event(&mut self, out: &mut [u8]) -> Result<usize, Fault>;
    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_acl(&mut self, out: &mut [u8]) -> Result<usize, Fault>;
}
