//! Legacy command set of the connsys Wi-Fi firmware: the commands the driver sends and the payload
//! length each one must have.
//!
//! Invariant: the firmware drops a command whose length differs from the structure it expects, and
//! sends no reply (device, 2026-11-04). So a payload of any other length is refused before a byte
//! is written, and a command without a measured length cannot be encoded at all.

/// Hardware transmit descriptor plus the command header, in front of every payload.
pub const HEADER_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// CE 0x03, scan request. The vendor structure is 1192 bytes, not the 1186 the older layout gave.
    Scan,
    /// CE 0x07, key install.
    Key,
    /// CE 0x12, BSS.
    Bss,
    /// CE 0x13, station record.
    Station,
    /// CE 0x1c, join or channel allowance.
    Join,
    /// CE 0x28, DBDC off.
    DbdcOff,
    /// CE 0x0f, channel domain in the older form. The newer 8-channel form stops the firmware's
    /// periodic events, so it is not a command here.
    ChannelDomain,
    /// CE 0x14, remove station. Its length is not measured yet, so it has no encoding.
    RemoveStation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The payload is not the length the firmware accepts.
    Length { expected: usize, got: usize },
    /// The command's length is not measured. The string names the design-note gap.
    Unproven(&'static str),
}

impl Command {
    pub const fn payload_len(self) -> Result<usize, &'static str> {
        match self {
            Self::Scan => Ok(1192),
            Self::Key => Ok(64),
            Self::Bss => Ok(116),
            Self::Station => Ok(200),
            Self::Join => Ok(24),
            Self::DbdcOff => Ok(36),
            Self::ChannelDomain | Self::RemoveStation => Err("G-W5"),
        }
    }
}

/// Length of the frame for `command` with `payload` bytes after the header. The frame is refused
/// before anything is written when the payload length is not the one the firmware accepts.
pub fn frame_len(command: Command, payload: usize) -> Result<usize, Error> {
    let expected = command.payload_len().map_err(Error::Unproven)?;
    if payload != expected {
        return Err(Error::Length {
            expected,
            got: payload,
        });
    }
    Ok(HEADER_BYTES + payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rule: a scan payload one byte short of the firmware's structure is refused with the length
    // the firmware wants. The 1186 byte scan the older layout sent was ignored without a reply.
    #[test]
    fn payload_of_the_wrong_length_is_refused_with_the_expected_length() {
        assert_eq!(
            frame_len(Command::Scan, 1186),
            Err(Error::Length {
                expected: 1192,
                got: 1186,
            })
        );
    }

    // Rule: a command whose length is not measured has no frame length, so an unmeasured station
    // removal never reaches the firmware. The firmware stops answering after that command.
    #[test]
    fn command_without_a_measured_length_is_refused() {
        assert_eq!(
            frame_len(Command::RemoveStation, 0),
            Err(Error::Unproven("G-W5"))
        );
    }

    // Rule: the frame is the 64 byte header followed by the payload, with no padding. Join is 24
    // bytes of payload, so its frame is 88 bytes.
    #[test]
    fn frame_is_header_plus_payload() {
        assert_eq!(frame_len(Command::Join, 24), Ok(88));
    }
}
