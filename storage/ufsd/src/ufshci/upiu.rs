//! UPIU, the 32-byte unit a command and its response travel in. Multi-byte fields are big-endian.

pub const LEN: usize = 32;
pub const COMMAND: u8 = 0x01;
pub const RESPONSE: u8 = 0x21;
pub const FLAG_READ: u8 = 0x40;
pub const FLAG_WRITE: u8 = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Response {
    pub response: u8,
    pub status: u8,
}

/// Writes a SCSI command UPIU for `lun` into `out`, which is at least `LEN` bytes.
pub fn encode_command(out: &mut [u8], lun: u8, tag: u8, flags: u8, expected: u32, cdb: &[u8; 16]) {
    let out = &mut out[..LEN];
    out.fill(0);
    out[0] = COMMAND;
    out[1] = flags;
    out[2] = lun;
    out[3] = tag;
    out[12..16].copy_from_slice(&expected.to_be_bytes());
    out[16..32].copy_from_slice(cdb);
}

/// Reads the response code and the SCSI status out of a response UPIU.
pub fn decode_response(bytes: &[u8]) -> Option<Response> {
    (bytes.len() >= LEN && bytes[0] == RESPONSE).then(|| Response {
        response: bytes[6],
        status: bytes[7],
    })
}
