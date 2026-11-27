pub trait Air {
    fn tune(&mut self, channel: u8) -> bool;
    fn transmit(&mut self, frame: &[u8]) -> bool;
}
