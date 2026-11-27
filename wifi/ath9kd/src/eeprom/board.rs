use super::Eeprom;
use crate::error::Error;
use crate::transport::Transport;
use crate::wmi::Wmi;

const SWITCH_COMMON: u32 = 0x9964;
const SWITCH_CHAIN_0: u32 = 0x9960;
const TIMING_CONTROL_4: u32 = 0x9920;
const IQ_CORRECTION_I: u32 = 0x7E0;
const IQ_CORRECTION_Q: u32 = 0x01F;
const GAIN_2GHZ: u32 = 0xA20C;
const GAIN_XATTEN1_MARGIN: u32 = 0x0001_F000;
const GAIN_XATTEN1_DB: u32 = 0x0000_003F;
const GAIN_XATTEN2_MARGIN: u32 = 0x003E_0000;
const GAIN_XATTEN2_DB: u32 = 0x0000_0FC0;
const RX_GAIN: u32 = 0x9848;
const RX_GAIN_ATTENUATION: u32 = 0x0000_3F80;
const RX_GAIN_MARGIN: u32 = 0x001F_C000;
const SECOND_CHAIN: u32 = 0x1000;
const MULTICHAIN_GAIN: u32 = 0x99AC;
const DIVERSITY_ALL: u32 = 0x7F00_0000;
const DIVERSITY_CONTROL: u32 = 0x0100_0000;
const DIVERSITY_ALT_LNA: u32 = 0x0600_0000;
const DIVERSITY_MAIN_LNA: u32 = 0x1800_0000;
const DIVERSITY_ALT_GAIN: u32 = 0x2000_0000;
const DIVERSITY_MAIN_GAIN: u32 = 0x4000_0000;
const CCK_DETECT: u32 = 0xA208;
const CCK_FAST_DIVERSITY: u32 = 0x2000;
const ANALOG_RF2G3: u32 = 0x7828;
const ANALOG_RF2G4: u32 = 0x782C;
const ANALOG_OUTPUT_CCK: u32 = 0x001C_0000;
const ANALOG_OUTPUT_PSK: u32 = 0x0003_8000;
const ANALOG_OUTPUT_QAM: u32 = 0x0000_7000;
const ANALOG_DRIVER_1: u32 = 0x00E0_0000;
const ANALOG_DRIVER_2: u32 = 0xE000_0000;
const ANALOG_SETTLE_US: u32 = 100;
const SETTLING: u32 = 0x9844;
const SETTLING_SWITCH: u32 = 0x0000_3F80;
const DESIRED_SIZE: u32 = 0x9850;
const DESIRED_SIZE_ADC: u32 = 0xFF;
const RF_CONTROL_4: u32 = 0x9834;
const RF_CONTROL_3: u32 = 0x9828;
const RF_CONTROL_3_END_TO_RX_ON: u32 = 0x00FF_0000;
const RF_CONTROL_2: u32 = 0x9824;
const RF_CONTROL_2_DATA_START: u32 = 0xFF;
const RF_CONTROL_2_PA_ON: u32 = 0xFF00;
const CCA: u32 = 0x9864;
const CCA_THRESHOLD_62: u32 = 0x000F_F000;
const EXTENSION_CCA: u32 = 0x99B8;
const EXTENSION_CCA_THRESHOLD_62: u32 = 0xFF;
const POWER_CONTROL_8: u32 = 0xA278;
const POWER_CONTROL_9: u32 = 0xA27C;
const POWER_CONTROL_10: u32 = 0xA394;
const POWER_CONTROL_11: u32 = 0xA398;
const POWER_CONTROL_12: u32 = 0xA3DC;
const POWER_CONTROL_13: u32 = 0xA3E0;
const SCALE_STEP_MASK: u32 = 0x1F;
const DEFAULT_ATTENUATION: u8 = 23;
const SCALE_FIVE: u32 = 0x0210_8421;
const SCALE_THREE: u32 = 0x0000_8021;
const SCALE_TWO: u32 = 0x0000_0021;
const REVISION_ATTENUATION: u16 = 3;
const REVISION_TIMING: u16 = 2;
const MODAL_DIVERSITY: u8 = 3;

const fn place(value: u32, mask: u32) -> u32 {
    (value << mask.trailing_zeros()) & mask
}

fn analog<T: Transport>(wmi: &mut Wmi<T>, address: u32, mask: u32, value: u8) -> Result<(), Error> {
    wmi.field(address, mask, u32::from(value))?;
    wmi.pause(ANALOG_SETTLE_US);
    Ok(())
}

fn scale<T: Transport>(wmi: &mut Wmi<T>, address: u32, mask: u32, step: u32) -> Result<(), Error> {
    wmi.read_modify_write(address, mask * step, mask * SCALE_STEP_MASK)
}

pub fn apply<T: Transport>(wmi: &mut Wmi<T>, eeprom: &Eeprom) -> Result<(), Error> {
    let modal = &eeprom.modal;
    let revision = eeprom.revision();
    wmi.put(SWITCH_COMMON, modal.common_control)?;
    wmi.read_modify_write(SWITCH_CHAIN_0, modal.chain_control, 0)?;
    wmi.read_modify_write(
        TIMING_CONTROL_4,
        place(u32::from(modal.iq_i), IQ_CORRECTION_I)
            | place(u32::from(modal.iq_q), IQ_CORRECTION_Q),
        IQ_CORRECTION_I | IQ_CORRECTION_Q,
    )?;
    let mut attenuation = DEFAULT_ATTENUATION;
    if revision >= REVISION_ATTENUATION {
        attenuation = modal.tx_rx_attenuation;
        for chain in [0, SECOND_CHAIN] {
            wmi.field(
                GAIN_2GHZ + chain,
                GAIN_XATTEN1_MARGIN,
                u32::from(modal.bsw_margin),
            )?;
            wmi.field(
                GAIN_2GHZ + chain,
                GAIN_XATTEN1_DB,
                u32::from(modal.bsw_attenuation),
            )?;
            wmi.field(
                GAIN_2GHZ + chain,
                GAIN_XATTEN2_MARGIN,
                u32::from(modal.xatten2_margin),
            )?;
            wmi.field(
                GAIN_2GHZ + chain,
                GAIN_XATTEN2_DB,
                u32::from(modal.xatten2_db),
            )?;
        }
    }
    for chain in [0, SECOND_CHAIN] {
        wmi.field(RX_GAIN + chain, RX_GAIN_ATTENUATION, u32::from(attenuation))?;
        wmi.field(
            RX_GAIN + chain,
            RX_GAIN_MARGIN,
            u32::from(modal.rx_tx_margin),
        )?;
    }
    if modal.version >= MODAL_DIVERSITY {
        let first = u32::from(modal.diversity_control_1);
        let second = u32::from(modal.diversity_control_2);
        wmi.read_modify_write(
            MULTICHAIN_GAIN,
            place(first, DIVERSITY_CONTROL)
                | place(second, DIVERSITY_ALT_LNA)
                | place(second >> 2, DIVERSITY_MAIN_LNA)
                | place(first >> 1, DIVERSITY_ALT_GAIN)
                | place(first >> 2, DIVERSITY_MAIN_GAIN),
            DIVERSITY_ALL,
        )?;
        wmi.read_modify_write(
            CCK_DETECT,
            place(first >> 3, CCK_FAST_DIVERSITY),
            CCK_FAST_DIVERSITY,
        )?;
    }
    analog(wmi, ANALOG_RF2G3, ANALOG_OUTPUT_CCK, modal.output_bias[0])?;
    analog(wmi, ANALOG_RF2G3, ANALOG_OUTPUT_PSK, modal.output_bias[1])?;
    analog(wmi, ANALOG_RF2G3, ANALOG_OUTPUT_QAM, modal.output_bias[2])?;
    analog(wmi, ANALOG_RF2G3, ANALOG_DRIVER_1, modal.driver_bias_1[0])?;
    analog(wmi, ANALOG_RF2G4, ANALOG_DRIVER_2, modal.driver_bias_2[0])?;
    wmi.field(SETTLING, SETTLING_SWITCH, u32::from(modal.switch_settling))?;
    wmi.field(
        DESIRED_SIZE,
        DESIRED_SIZE_ADC,
        u32::from(modal.adc_desired_size),
    )?;
    let xpa_off = u32::from(modal.tx_end_to_xpa_off);
    let xpa_on = u32::from(modal.tx_frame_to_xpa_on);
    wmi.read_modify_write(
        RF_CONTROL_4,
        place(xpa_off, 0x00FF_0000)
            | place(xpa_off, 0xFF00_0000)
            | place(xpa_on, 0xFF)
            | place(xpa_on, 0xFF00),
        0,
    )?;
    wmi.field(
        RF_CONTROL_3,
        RF_CONTROL_3_END_TO_RX_ON,
        u32::from(modal.tx_end_to_rx_on),
    )?;
    wmi.field(CCA, CCA_THRESHOLD_62, u32::from(modal.threshold_62))?;
    wmi.field(
        EXTENSION_CCA,
        EXTENSION_CCA_THRESHOLD_62,
        u32::from(modal.threshold_62),
    )?;
    if revision >= REVISION_TIMING {
        wmi.field(
            RF_CONTROL_2,
            RF_CONTROL_2_DATA_START,
            u32::from(modal.tx_frame_to_data_start),
        )?;
        wmi.field(
            RF_CONTROL_2,
            RF_CONTROL_2_PA_ON,
            u32::from(modal.tx_frame_to_pa_on),
        )?;
    }
    let step = u32::from(modal.baseband_scale & 0x1F);
    if eeprom.tx_gain_kind() == 0 && step != 0 {
        for address in [POWER_CONTROL_8, POWER_CONTROL_10, POWER_CONTROL_12] {
            scale(wmi, address, SCALE_FIVE, step)?;
        }
        scale(wmi, POWER_CONTROL_9, SCALE_THREE, step)?;
        scale(wmi, POWER_CONTROL_11, SCALE_TWO, step)?;
        scale(wmi, POWER_CONTROL_13, SCALE_TWO, step)?;
    }
    Ok(())
}
