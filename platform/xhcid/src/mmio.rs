/// One register window, addressed by byte offset from the window base. A refused access returns
/// `None` or `false` and the caller stops before it touches anything else.
pub trait Registers {
    fn get(&mut self, offset: u32) -> Option<u32>;
    fn put(&mut self, offset: u32, value: u32) -> bool;
}

/// Monotonic time and busy delays. Every wait in this package is bounded by `now_ns`.
pub trait Clock {
    fn now_ns(&mut self) -> u64;
    fn delay_us(&mut self, microseconds: u32);
}
