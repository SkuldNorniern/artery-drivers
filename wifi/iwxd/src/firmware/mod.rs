pub mod pnvm;
pub mod tlv;
pub mod ucode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Truncated,
    BadMagic,
    BadLength(u32),
    BadValue(u32),
    TooManySections,
    NoSections,
    NoLoader,
    NoMatch,
}

#[cfg(test)]
mod tests;
