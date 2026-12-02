use super::radio::Radio;
use crate::pcie::{Error, Hardware};
use softmac::air::Air;
use wifiport::message::{Bind, InstallKey, Refusal, Scan};

pub struct Driver<'a, H: Hardware> {
    pub hw: &'a mut H,
    pub radio: &'a mut Radio,
}

impl<H: Hardware> Air for Driver<'_, H> {
    fn tune(&mut self, channel: u8) -> bool {
        self.radio.tune(self.hw, channel).is_ok()
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        self.radio.transmit(self.hw, frame).is_ok()
    }

    fn offload_scan(&mut self, scan: &Scan) -> Option<Result<(), Refusal>> {
        Some(self.radio.start_scan(self.hw, scan))
    }

    fn install_key(&mut self, key: &InstallKey) -> Result<(), Refusal> {
        self.radio
            .install_key(self.hw, key)
            .map_err(|_| Refusal::NoKeySlot)
    }

    fn bind(&mut self, bind: &Bind) -> Result<(), Refusal> {
        self.radio.bind(self.hw, bind).map_err(|error| match error {
            Error::NotTuned => Refusal::NoChannel,
            _ => Refusal::Busy,
        })
    }

    fn unbind(&mut self) {
        self.radio.unbind(self.hw);
    }
}
