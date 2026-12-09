use artery_abi::power::{
    CHARGE_CHARGING, CHARGE_DISCHARGING, CHARGE_FULL, CHARGE_UNKNOWN, POWER_AC_ONLINE,
    POWER_AC_PRESENT, POWER_BATTERY_PRESENT, POWER_PERCENT_KNOWN, PowerReport,
};

/// STATUS bit the MAX17042 register family sets when no battery is attached.
const STATUS_BATTERY_ABSENT: u16 = 1 << 3;
/// CHGIN_OK in the charger's interrupt-OK register: the input is above the charger threshold.
const CHGIN_OK: u8 = 1 << 6;
/// CHG_DTLS in the CHG_DETAILS_01 register (0xB4). The code the charger shows while the battery
/// is full on input, from the stock kernel's logs: 0x38 with MODE(0x4) in 1298 samples. Other codes
/// are not mapped to a state, since the same code (0x33) reads both Full and Charging.
const CHG_DTLS_MASK: u8 = 0x0F;
const DTLS_FULL: u8 = 0x8;

/// One read of the fuel gauge and the charger, before it is turned into a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub status: u16,
    pub repsoc: u16,
    pub vcell: u16,
    pub current: u16,
    pub chgin_ok: u8,
    pub chg_details: u8,
}

/// Cell voltage in millivolts from the VCELL register. The register holds two 12-bit fields in
/// 78.125 uV steps: the low field counts directly, and the field in the top nibble counts in 16x
/// units, as the vendor driver converts it.
#[must_use]
pub fn vcell_mv(raw: u16) -> u32 {
    let low = u32::from(raw & 0x0FFF) * 78_125 / 1_000_000;
    let high = u32::from((raw & 0xF000) >> 4) * 78_125 / 1_000_000;
    low + (high << 4)
}

/// The state of charge counts in 1/256 percent, so the whole percent is the high byte.
#[must_use]
pub fn percent(repsoc: u16) -> u8 {
    ((repsoc >> 8).min(100)) as u8
}

/// Current in milliamps from the signed current register. The register counts 1.5625 uV across the
/// sense resistor, so one step is 1.5625e6 / R_uohm microamps, with R in micro-ohms.
#[must_use]
pub fn current_ma(raw: u16, rsense_micro_ohm: u32) -> i32 {
    let steps = i64::from(raw as i16);
    let microamps = steps * 1_562_500 / i64::from(rsense_micro_ohm);
    (microamps / 1000) as i32
}

#[must_use]
pub fn charge(battery: bool, input_ok: bool, details: u8) -> u8 {
    if !battery {
        return CHARGE_UNKNOWN;
    }
    match (input_ok, details & CHG_DTLS_MASK) {
        (false, _) => CHARGE_DISCHARGING,
        (true, DTLS_FULL) => CHARGE_FULL,
        (true, _) => CHARGE_CHARGING,
    }
}

#[must_use]
pub fn report(sample: Sample) -> PowerReport {
    let battery = sample.status & STATUS_BATTERY_ABSENT == 0;
    let input_ok = sample.chgin_ok & CHGIN_OK != 0;
    let mut flags = 0;
    if battery {
        flags |= POWER_BATTERY_PRESENT | POWER_PERCENT_KNOWN;
    }
    if input_ok {
        flags |= POWER_AC_PRESENT | POWER_AC_ONLINE;
    }
    PowerReport {
        flags,
        charge: charge(battery, input_ok, sample.chg_details),
        battery_percent: if battery { percent(sample.repsoc) } else { 0 },
        backlight_percent: 0,
        minutes_left: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_of_charge_register_counts_in_one_two_hundred_and_fifty_sixth_of_a_percent() {
        assert_eq!(percent(0x6400), 100);
        assert_eq!(percent(0x3280), 50);
        assert_eq!(percent(0x00FF), 0);
    }

    #[test]
    fn a_state_of_charge_above_one_hundred_percent_reads_as_one_hundred() {
        assert_eq!(percent(0x6500), 100);
    }

    #[test]
    fn the_cell_voltage_register_converts_to_millivolts_as_the_vendor_driver_does() {
        assert_eq!(vcell_mv(0xD8B4), 4334);
    }

    #[test]
    fn an_unplugged_charger_never_reads_as_charging() {
        assert_eq!(charge(true, false, 0x32), CHARGE_DISCHARGING);
    }

    #[test]
    fn the_charger_registers_of_a_full_battery_on_usb_read_as_full() {
        // CHG_DETAILS_00 0xE0, CHG_DETAILS_01 0x38, CHG_DETAILS_02 0x00; CHGIN_OK 0xDF on 0xB2.
        let report = report(Sample {
            status: 0,
            repsoc: 0x6300,
            vcell: 0xD8B4,
            current: 0,
            chgin_ok: 0xDF,
            chg_details: 0x38,
        });
        assert_eq!(report.charge, CHARGE_FULL);
        assert_ne!(report.flags & POWER_AC_ONLINE, 0);
    }

    #[test]
    fn a_register_word_of_ten_milliamps_at_twenty_milliohms_reads_as_under_one_milliamp() {
        assert_eq!(current_ma(10, 20_000), 0);
    }

    #[test]
    fn a_current_register_of_two_hundred_fifty_six_steps_reads_as_twenty_milliamps() {
        assert_eq!(current_ma(256, 20_000), 20);
    }

    #[test]
    fn the_current_register_is_signed_so_a_negative_word_reads_as_discharge() {
        assert_eq!(current_ma(0xFF00, 20_000), -20);
    }

    #[test]
    fn a_missing_battery_reports_no_percent_and_no_charge_state() {
        let report = report(Sample {
            status: STATUS_BATTERY_ABSENT,
            repsoc: 0x6400,
            vcell: 0,
            current: 0,
            chgin_ok: CHGIN_OK,
            chg_details: 0x32,
        });
        assert_eq!(report.flags & POWER_BATTERY_PRESENT, 0);
        assert_eq!(report.battery_percent, 0);
        assert_eq!(report.charge, CHARGE_UNKNOWN);
        assert_eq!(
            PowerReport::from_registers(report.registers()),
            Some(report)
        );
    }
}
