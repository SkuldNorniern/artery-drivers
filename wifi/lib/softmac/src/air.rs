use wifiport::message::{Bind, InstallKey, Refusal};

pub trait Air {
    fn tune(&mut self, channel: u8) -> bool;
    fn transmit(&mut self, frame: &[u8]) -> bool;

    fn install_key(&mut self, _key: &InstallKey) -> Result<(), Refusal> {
        Err(Refusal::NoKeySlot)
    }

    fn remove_keys(&mut self) {}

    fn bind(&mut self, _bind: &Bind) -> Result<(), Refusal> {
        Ok(())
    }

    fn unbind(&mut self) {}
}
