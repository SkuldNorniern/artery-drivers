#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Stalled,
    Timeout,
    Disconnected,
}

pub trait Transport {
    fn control_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), Fault>;
    fn interrupt_out(&mut self, frame: &[u8]) -> Result<(), Fault>;
    fn interrupt_in(&mut self, out: &mut [u8]) -> Result<usize, Fault>;
    fn pause(&mut self, microseconds: u32);
}
