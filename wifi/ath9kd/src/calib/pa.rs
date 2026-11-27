use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;

const TOP2: u32 = 0x7868;
const TOP3: u32 = 0x786C;
const TOP3_POWER_DOWN_DAC: u32 = 0x0080_0000;
const RX_TX_BASEBAND_1: u32 = 0x7854;
const POWER_DOWN_RX_TX: u32 = 0x0000_0020;
const POWER_DOWN_V2I: u32 = 0x0000_0080;
const POWER_DOWN_DAC_INTERFACE: u32 = 0x0000_0100;
const RF2G1: u32 = 0x7820;
const ENABLE_PA_CAL: u32 = 0x0000_0800;
const POWER_DOWN_DRIVER_1: u32 = 0x0200_0000;
const POWER_DOWN_DRIVER_2: u32 = 0x0100_0000;
const POWER_DOWN_PA_OUT: u32 = 0x0080_0000;
const RF2G2: u32 = 0x7824;
const OFFSET_CAL: u32 = 0x0000_1000;
const RF2G3: u32 = 0x7828;
const COMPENSATION: u32 = 0x0000_0FFF;
const RF2G6: u32 = 0x7834;
const OFFSET_FIELD: u32 = 0x07F0_0000;
const OFFSET_SHIFT: u32 = 20;
const RF2G7: u32 = 0x7838;
const POWER_DOWN_DB: u32 = 0x0000_0002;
const GAIN_TABLE_2_7: u32 = 0xE000_0000;
const RF2G8: u32 = 0x783C;
const GAIN_TABLE_2_8: u32 = 0x0001_C000;
const RF2G9: u32 = 0x7840;
const BASEBAND_GATE: u32 = 0x9808;
const BASEBAND_GATE_BIT: u32 = 1 << 27;
const TOP2_CALIBRATE: u32 = 0xCA03_58A0;
const SETTLE_US: u32 = 30;
const MAXIMUM_SKIP: u32 = 8;
const SAVED: [u32; 8] = [
    TOP3,
    RX_TX_BASEBAND_1,
    RF2G1,
    RF2G2,
    TOP2,
    RF2G8,
    RF2G7,
    RF2G3,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    remaining: u32,
    maximum: u32,
    previous: Option<u32>,
}

impl Skip {
    pub const fn new() -> Self {
        Self {
            remaining: 0,
            maximum: 1,
            previous: None,
        }
    }

    fn record(&mut self, offset: u32, first: bool) {
        if !first && self.previous == Some(offset) {
            if self.maximum < MAXIMUM_SKIP {
                self.maximum *= 2;
            }
            self.remaining = self.maximum;
        } else {
            self.maximum = 1;
            self.remaining = 0;
            self.previous = Some(offset);
        }
    }
}

impl Default for Skip {
    fn default() -> Self {
        Self::new()
    }
}

pub fn calibrate<T: Transport>(
    wmi: &mut Wmi<T>,
    skip: &mut Skip,
    first: bool,
) -> Result<(), Error> {
    if !first && skip.remaining != 0 {
        skip.remaining -= 1;
        return Ok(());
    }
    let mut saved = [0u32; 8];
    wmi.read_many(&SAVED, &mut saved)?;
    wmi.clear(RF2G6, 1)?;
    wmi.set(BASEBAND_GATE, BASEBAND_GATE_BIT)?;
    wmi.set(TOP3, TOP3_POWER_DOWN_DAC)?;
    wmi.set(RX_TX_BASEBAND_1, POWER_DOWN_RX_TX)?;
    wmi.set(RX_TX_BASEBAND_1, POWER_DOWN_V2I)?;
    wmi.set(RX_TX_BASEBAND_1, POWER_DOWN_DAC_INTERFACE)?;
    wmi.clear(RF2G2, OFFSET_CAL)?;
    wmi.clear(RF2G7, POWER_DOWN_DB)?;
    wmi.clear(RF2G1, ENABLE_PA_CAL)?;
    wmi.clear(RF2G1, POWER_DOWN_DRIVER_1)?;
    wmi.clear(RF2G1, POWER_DOWN_DRIVER_2)?;
    wmi.clear(RF2G1, POWER_DOWN_PA_OUT)?;
    wmi.field(RF2G8, GAIN_TABLE_2_8, 7)?;
    wmi.field(RF2G7, GAIN_TABLE_2_7, 0)?;
    wmi.field(RF2G3, COMPENSATION, 0xFFF)?;
    wmi.put(TOP2, TOP2_CALIBRATE)?;
    wmi.pause(SETTLE_US);
    wmi.field(RF2G6, OFFSET_FIELD, 0)?;
    let mut value = 0;
    for bit in (1..=6).rev() {
        value = wmi.read(RF2G6)? | 1 << (OFFSET_SHIFT + bit);
        wmi.put(RF2G6, value)?;
        wmi.pause(1);
        value &= !(1 << (OFFSET_SHIFT + bit));
        value |= (wmi.read(RF2G9)? & 1) << (OFFSET_SHIFT + bit);
        wmi.put(RF2G6, value)?;
    }
    skip.record((value >> OFFSET_SHIFT) & 0x7F, first);
    wmi.set(RF2G6, 1)?;
    wmi.clear(BASEBAND_GATE, BASEBAND_GATE_BIT)?;
    wmi.write(SAVED.iter().zip(saved).map(|(address, value)| Write {
        address: *address,
        value,
    }))
}
