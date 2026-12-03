use crate::fake::{Device, Op};
use crate::fixtures::connected;
use crate::ini::{self, ChannelMode, TxGain};

const TWO_GHZ: ChannelMode = ChannelMode {
    five_ghz: false,
    ht40: false,
};

fn loaded(gain: TxGain) -> Device {
    let device = Device::new();
    let mut wmi = connected(&device);
    ini::load(&mut wmi, TWO_GHZ, gain).expect("initial values");
    device
}

#[test]
fn eeprom_tx_gain_type_one_selects_the_high_power_table() {
    assert_eq!(TxGain::from_eeprom(1), TxGain::High);
}

#[test]
fn any_other_eeprom_tx_gain_type_selects_the_normal_table() {
    for kind in [0, 2, 3, 0xFF] {
        assert_eq!(TxGain::from_eeprom(kind), TxGain::Normal);
    }
}

#[test]
fn normal_gain_programs_the_normal_table_column_for_2ghz_ht20() {
    let device = loaded(TxGain::Normal);
    let state = device.state();
    assert_eq!(state.registers[&0xA304], 0x0000_9200);
    assert_eq!(state.registers[&0xA308], 0x0001_0208);
}

#[test]
fn high_power_gain_programs_the_high_power_table_column_for_2ghz_ht20() {
    let device = loaded(TxGain::High);
    let state = device.state();
    assert_eq!(state.registers[&0xA300], 0x0001_0000);
    assert_eq!(state.registers[&0xA304], 0x0001_6200);
}

#[test]
fn tx_gain_registers_are_written_after_the_modes_and_before_the_common_values() {
    let device = loaded(TxGain::Normal);
    let state = device.state();
    let position = |address: u32| {
        state
            .trace
            .iter()
            .position(|op| matches!(op, Op::Write(a, _) if *a == address))
    };
    let modes = position(0x1030).expect("a mode register");
    let gain = position(0xA304).expect("a gain register");
    let common = position(0x000C).expect("a common register");
    assert!(modes < gain);
    assert!(gain < common);
}
