use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::{Command, MAX_PARAMS, Wmi};

const WRITE_BYTES: usize = 8;
const RMW_BYTES: usize = 12;
const POLL_US: u32 = 100;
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

    pub fn write<I: IntoIterator<Item = Write>>(&mut self, writes: I) -> Result<(), Error> {
        let mut params = [0u8; MAX_PARAMS];
        let mut count = 0;
        for write in writes {
            let at = count * WRITE_BYTES;
            params[at..at + 4].copy_from_slice(&write.address.to_be_bytes());
            params[at + 4..at + WRITE_BYTES].copy_from_slice(&write.value.to_be_bytes());
            count += 1;
            if count == WRITES_PER_COMMAND {
                self.flush_writes(&params[..count * WRITE_BYTES])?;
                count = 0;
            }
        }
        if count > 0 {
            self.flush_writes(&params[..count * WRITE_BYTES])?;
        }
        Ok(())
    }

    fn flush_writes(&mut self, params: &[u8]) -> Result<(), Error> {
        let mut status = [0u8; 4];
        self.command(Command::RegWrite, params, &mut status)?;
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

impl<T: Transport> Wmi<T> {
    pub fn put(&mut self, address: u32, value: u32) -> Result<(), Error> {
        self.write([Write { address, value }])
    }

    pub fn set(&mut self, address: u32, mask: u32) -> Result<(), Error> {
        self.read_modify_write(address, mask, 0)
    }

    pub fn clear(&mut self, address: u32, mask: u32) -> Result<(), Error> {
        self.read_modify_write(address, 0, mask)
    }

    pub fn field(&mut self, address: u32, mask: u32, value: u32) -> Result<(), Error> {
        let shifted = (value << mask.trailing_zeros()) & mask;
        self.read_modify_write(address, shifted, mask)
    }

    pub fn wait(
        &mut self,
        address: u32,
        mask: u32,
        value: u32,
        timeout_us: u32,
    ) -> Result<(), Error> {
        for _ in 0..timeout_us / POLL_US {
            if self.read(address)? & mask == value {
                return Ok(());
            }
            self.pause(POLL_US);
        }
        Err(Error::Timeout(address))
    }
}
