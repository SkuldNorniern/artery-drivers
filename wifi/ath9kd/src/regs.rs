use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::{Command, MAX_PARAMS, Wmi};

const WRITE_BYTES: usize = 8;
const RMW_BYTES: usize = 12;
pub const WRITES_PER_COMMAND: usize = MAX_PARAMS / WRITE_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub address: u32,
    pub value: u32,
}

impl<T: Transport> Wmi<T> {
    pub fn read(&mut self, address: u32) -> Result<u32, Error> {
        let mut reply = [0u8; 4];
        let count = self.command(Command::RegRead, &address.to_be_bytes(), &mut reply)?;
        if count < reply.len() {
            return Err(Error::Malformed);
        }
        Ok(u32::from_be_bytes(reply))
    }

    pub fn write(&mut self, writes: &[Write]) -> Result<(), Error> {
        for batch in writes.chunks(WRITES_PER_COMMAND) {
            let mut params = [0u8; MAX_PARAMS];
            let (slots, _) = params.as_chunks_mut::<WRITE_BYTES>();
            for (slot, write) in slots.iter_mut().zip(batch) {
                slot[..4].copy_from_slice(&write.address.to_be_bytes());
                slot[4..].copy_from_slice(&write.value.to_be_bytes());
            }
            let mut status = [0u8; 4];
            self.command(
                Command::RegWrite,
                &params[..batch.len() * WRITE_BYTES],
                &mut status,
            )?;
        }
        Ok(())
    }

    pub fn read_modify_write(&mut self, address: u32, set: u32, clear: u32) -> Result<(), Error> {
        let mut params = [0u8; RMW_BYTES];
        params[..4].copy_from_slice(&address.to_be_bytes());
        params[4..8].copy_from_slice(&set.to_be_bytes());
        params[8..].copy_from_slice(&clear.to_be_bytes());
        let mut status = [0u8; 4];
        self.command(Command::RegRmw, &params, &mut status)?;
        Ok(())
    }
}
