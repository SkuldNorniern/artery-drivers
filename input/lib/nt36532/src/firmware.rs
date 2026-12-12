//! The touch firmware blob. The driver fetches it by name through `firmwareport`, the same way
//! the Wi-Fi drivers do, and checks it before the controller is given any of it.

/// The chip part of the firmware request.
pub const CHIP: &[u8] = b"nt36532";
/// The panel variants: the firmware requested depends on the panel the strap reports.
pub const ROLE_BOE: &[u8] = b"fw-boe";
pub const ROLE_TM: &[u8] = b"fw-tm";
pub const VERSION: &[u8] = b"1";

/// The three bytes the blob ends with. The vendor loader looks for this end flag before it
/// trusts the blob's layout.
pub const END_FLAG: &[u8] = b"NVT";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooShort,
    EndFlag,
}

/// Accepts a blob only when it ends with the end flag and is at least as long as the flag.
pub fn check(blob: &[u8]) -> Result<(), Error> {
    if blob.len() < END_FLAG.len() {
        return Err(Error::TooShort);
    }
    if !blob.ends_with(END_FLAG) {
        return Err(Error::EndFlag);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blob_that_ends_with_the_end_flag_passes_the_header_check() {
        let mut blob = [0u8; 64];
        blob[61..].copy_from_slice(END_FLAG);
        assert_eq!(check(&blob), Ok(()));
    }

    #[test]
    fn a_blob_without_the_end_flag_at_its_end_is_refused() {
        let mut blob = [0u8; 64];
        blob[60..63].copy_from_slice(END_FLAG);
        assert_eq!(check(&blob), Err(Error::EndFlag));
    }

    #[test]
    fn a_blob_shorter_than_the_end_flag_is_refused_as_too_short() {
        assert_eq!(check(b"NV"), Err(Error::TooShort));
    }
}
