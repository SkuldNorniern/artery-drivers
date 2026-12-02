use wifiport::message::{Bind, InstallKey, Refusal, Scan};

pub trait Air {
    fn tune(&mut self, channel: u8) -> bool;
    fn transmit(&mut self, frame: &[u8]) -> bool;

    fn install_key(&mut self, _key: &InstallKey) -> Result<(), Refusal> {
        Err(Refusal::NoKeySlot)
    }

    fn offload_scan(&mut self, _scan: &Scan) -> Option<Result<(), Refusal>> {
        None
    }

    fn remove_keys(&mut self) {}

    fn bind(&mut self, _bind: &Bind) -> Result<(), Refusal> {
        Ok(())
    }

    fn unbind(&mut self) {}
}
