use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;

pub mod ar9271;

const PHY_BASE: u32 = 0x9800;
const ADC_SERIAL_CTL: u32 = 0x9830;
const ADC_EXTERNAL_RADIO: u32 = 0x0000_0001;
const ADC_INTERNAL_ADDAC: u32 = 0x0000_0000;
const CCK_DETECT: u32 = 0xA208;
const CCK_WEAK_SIGNAL_MASK: u32 = 0x0000_003F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelMode {
    pub five_ghz: bool,
    pub ht40: bool,
}

impl ChannelMode {
    pub const fn column(self) -> usize {
        match (self.five_ghz, self.ht40) {
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
            (false, false) => 4,
        }
    }
}

fn column_of<const N: usize>(rows: &[[u32; N]], column: usize) -> impl Iterator<Item = Write> + '_ {
    rows.iter().map(move |row| Write {
        address: row[0],
        value: row[column],
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxGain {
    Normal,
    High,
}

impl TxGain {
    const HIGH_POWER: u8 = 1;

    pub const fn from_eeprom(kind: u8) -> Self {
        if kind == Self::HIGH_POWER {
            Self::High
        } else {
            Self::Normal
        }
    }

    const fn table(self) -> &'static [[u32; 5]; 33] {
        match self {
            Self::Normal => &ar9271::TX_GAIN_NORMAL,
            Self::High => &ar9271::TX_GAIN_HIGH,
        }
    }
}

pub fn load<T: Transport>(wmi: &mut Wmi<T>, mode: ChannelMode, gain: TxGain) -> Result<(), Error> {
    let column = mode.column();
    wmi.write([Write {
        address: PHY_BASE,
        value: 0x7,
    }])?;
    wmi.write([Write {
        address: ADC_SERIAL_CTL,
        value: ADC_EXTERNAL_RADIO,
    }])?;
    wmi.write([Write {
        address: ADC_SERIAL_CTL,
        value: ADC_INTERNAL_ADDAC,
    }])?;
    wmi.write(column_of(&ar9271::MODES, column))?;
    wmi.write(column_of(gain.table(), column))?;
    wmi.write(column_of(&ar9271::COMMON, 1))
}

pub fn load_ani<T: Transport>(wmi: &mut Wmi<T>, column: usize) -> Result<(), Error> {
    for row in &ar9271::ANI {
        if row[0] == CCK_DETECT {
            let original = wmi.read(CCK_DETECT)?;
            let value = (row[column] & CCK_WEAK_SIGNAL_MASK) | (original & !CCK_WEAK_SIGNAL_MASK);
            wmi.write([Write {
                address: CCK_DETECT,
                value,
            }])?;
        } else {
            wmi.write([Write {
                address: row[0],
                value: row[column],
            }])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;
    use crate::fixtures::connected;

    #[test]
    fn ani_cck_detect_write_changes_only_the_weak_signal_bits() {
        let device = Device::new();
        device.state().registers.insert(CCK_DETECT, 0xFFFF_FFC0);
        let mut wmi = connected(&device);
        load_ani(&mut wmi, 1).expect("ani values");
        assert_eq!(wmi.read(CCK_DETECT), Ok(0xFFFF_FFC8));
    }
}
