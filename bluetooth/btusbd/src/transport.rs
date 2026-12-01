pub use usbgrant::bus::Fault;

pub trait Transport {
    fn send_command(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_event(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault>;
    fn send_acl(&mut self, packet: &[u8]) -> Result<(), Fault>;
    fn receive_acl(&mut self, out: &mut [u8], timeout_ms: u32) -> Result<usize, Fault>;
    fn pause(&mut self, milliseconds: u32);
    fn now_ms(&mut self) -> u64;
}
