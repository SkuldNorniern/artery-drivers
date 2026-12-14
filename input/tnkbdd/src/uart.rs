//! The UART the keyboard's frames arrive on. Its register map and the keyboard's handshake are not
//! proven on this board, so the driver reads and writes neither.

pub const REGISTERS_PROVEN: bool = false;
pub const REGISTERS_REASON: &str =
    "the UART register map of serial@11004000 is not proven on this board";

pub const HANDSHAKE_PROVEN: bool = false;
pub const HANDSHAKE_REASON: &str = "the keyboard handshake is not proven, so no command is sent";
