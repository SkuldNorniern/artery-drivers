use rtlusb::bus::Registers;
use usbgrant::bus::{Control, Fault};

pub const INTERFACE_USB: u8 = 1 << 1;
pub const INTERFACE_PCI: u8 = 1 << 2;
pub const INTERFACE_ANY: u8 = 0b1111;

const POLL_LIMIT: u32 = 20_000;
const MCUFW_CTRL: u16 = 0x0080;
const RAM_DL_SEL: u8 = 1 << 7;
const RSV_CTRL: u16 = 0x001C;
const RSV_CTRL_HIGH: u16 = 0x001D;
const MCU_IO_ENABLE: u8 = 1 << 1;
const MCU_IO_WRAPPER: u8 = 1 << 3;
const SYS_FUNC_EN: u16 = 0x0002;
const SYS_FUNC_EN_HIGH: u16 = 0x0003;
const CPU_ENABLE: u8 = 1 << 2;
const BB_RESET: u8 = (1 << 0) | (1 << 1);
const FPGA_RF_PARA: u16 = 0x08B4;
const RF_CTRL: u16 = 0x001F;
const RF_B_CTRL: u16 = 0x0076;
const APS_FSMCO_HIGH: u16 = 0x0005;
const MAC_OFF: u8 = 1 << 1;
const MAC_ENABLE: u8 = 1 << 0;
const CR: u16 = 0x0100;
const MAC_TRX_ENABLE: u16 = 0x063F;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Write,
    Poll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub offset: u16,
    pub interfaces: u8,
    pub action: Action,
    pub mask: u8,
    pub value: u8,
}

const fn write(offset: u16, interfaces: u8, mask: u8, value: u8) -> Step {
    Step {
        offset,
        interfaces,
        action: Action::Write,
        mask,
        value,
    }
}

const fn poll(offset: u16, interfaces: u8, mask: u8, value: u8) -> Step {
    Step {
        offset,
        interfaces,
        action: Action::Poll,
        mask,
        value,
    }
}

const CARD_DISABLED_TO_ENABLED: &[Step] = &[
    write(0x0012, INTERFACE_ANY, 0x01, 0x01),
    write(0x0014, INTERFACE_ANY, 0x80, 0x00),
    write(0x0015, INTERFACE_ANY, 0x01, 0x00),
    write(0x0023, INTERFACE_ANY, 0x10, 0x00),
    write(0x0046, INTERFACE_ANY, 0xFF, 0x00),
    write(0x0043, INTERFACE_ANY, 0xFF, 0x00),
    write(0x0005, INTERFACE_PCI, 0x04, 0x00),
    write(0x0005, INTERFACE_ANY, 0x08, 0x00),
    write(0x0003, INTERFACE_ANY, 0x04, 0x04),
    write(0x0301, INTERFACE_PCI, 0xFF, 0x00),
    write(0x0024, INTERFACE_USB, 0x02, 0x02),
    write(0x0028, INTERFACE_USB, 0x08, 0x08),
];

const CARD_ENABLED_TO_ACTIVE: &[Step] = &[
    write(0x0005, INTERFACE_ANY, 0x04, 0x00),
    poll(0x0006, INTERFACE_ANY, 0x02, 0x02),
    write(0x0005, INTERFACE_PCI, 0x80, 0x00),
    write(0x0005, INTERFACE_ANY, 0x08, 0x00),
    write(0x0005, INTERFACE_ANY, 0x01, 0x01),
    poll(0x0005, INTERFACE_ANY, 0x01, 0x00),
    write(0x0024, INTERFACE_USB, 0x02, 0x00),
    write(0x0028, INTERFACE_USB, 0x08, 0x00),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transfer,
    Poll,
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Transfer
    }
}

fn run_step<B: Control>(registers: &mut Registers<B>, step: &Step) -> Result<(), Error> {
    match step.action {
        Action::Write => {
            let mut value = [0u8; 1];
            registers.read(step.offset, &mut value)?;
            let value = (value[0] & !step.mask) | (step.value & step.mask);
            registers.write(step.offset, &[value])?;
        }
        Action::Poll => {
            for _ in 0..POLL_LIMIT {
                let mut value = [0u8; 1];
                registers.read(step.offset, &mut value)?;
                if value[0] & step.mask == step.value & step.mask {
                    return Ok(());
                }
            }
            return Err(Error::Poll);
        }
    }
    Ok(())
}

fn run_sequence<B: Control>(registers: &mut Registers<B>, sequence: &[Step]) -> Result<(), Error> {
    for step in sequence
        .iter()
        .filter(|step| step.interfaces & INTERFACE_USB != 0)
    {
        run_step(registers, step)?;
    }
    Ok(())
}

fn update<B: Control>(
    registers: &mut Registers<B>,
    address: u16,
    set: u8,
    clear: u8,
) -> Result<(), Fault> {
    let mut value = [0u8; 1];
    registers.read(address, &mut value)?;
    registers.write(address, &[(value[0] & !clear) | set])
}

fn reset_mcu<B: Control>(registers: &mut Registers<B>) -> Result<(), Fault> {
    update(registers, RSV_CTRL, 0, MCU_IO_ENABLE)?;
    update(registers, RSV_CTRL_HIGH, 0, MCU_IO_WRAPPER)?;
    update(registers, SYS_FUNC_EN_HIGH, 0, CPU_ENABLE)?;
    update(registers, RSV_CTRL, 0, MCU_IO_ENABLE)?;
    update(registers, RSV_CTRL_HIGH, MCU_IO_WRAPPER, 0)?;
    update(registers, SYS_FUNC_EN_HIGH, CPU_ENABLE, 0)
}

fn warm_reset<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    let mut firmware_control = [0u8; 1];
    registers.read(MCUFW_CTRL, &mut firmware_control)?;
    if firmware_control[0] & RAM_DL_SEL == 0 {
        return Ok(());
    }
    reset_mcu(registers)?;
    registers.write(MCUFW_CTRL, &[0])?;
    let rf_para = registers.get(FPGA_RF_PARA, 4)?;
    registers.put(FPGA_RF_PARA, 4, rf_para | (1 << 6))?;
    update(registers, SYS_FUNC_EN, 0, BB_RESET)?;
    registers.write(RF_CTRL, &[0])?;
    registers.write(CR, &[0, 0])?;
    update(registers, APS_FSMCO_HIGH, MAC_OFF, 0)?;
    let mut value = [0u8; 1];
    let mut released = false;
    for _ in 0..POLL_LIMIT {
        registers.read(APS_FSMCO_HIGH, &mut value)?;
        if value[0] & MAC_OFF == 0 {
            released = true;
            break;
        }
    }
    if !released {
        return Err(Error::Poll);
    }
    registers.write(APS_FSMCO_HIGH, &[value[0] | MAC_ENABLE])?;
    update(registers, SYS_FUNC_EN_HIGH, 0, (1 << 4) | (1 << 7))?;
    update(registers, SYS_FUNC_EN_HIGH, (1 << 4) | (1 << 7), 0)?;
    Ok(())
}

pub fn prepare<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    for address in [RF_CTRL, RF_B_CTRL] {
        registers.write(address, &[5])?;
        registers.write(address, &[7])?;
    }
    warm_reset(registers)
}

pub fn card_enable<B: Control>(registers: &mut Registers<B>) -> Result<(), Error> {
    run_sequence(registers, CARD_DISABLED_TO_ENABLED)?;
    run_sequence(registers, CARD_ENABLED_TO_ACTIVE)?;
    registers.write(CR, &MAC_TRX_ENABLE.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Device;

    const CARD_STATUS_POLL: u16 = 0x0006;
    const CARD_STATUS: u16 = 0x0005;
    const PCI_ONLY: u16 = 0x0301;

    #[derive(Default)]
    struct Board {
        device: Device,
        writes: Vec<u16>,
        powers_up: bool,
    }

    impl Control for Board {
        fn control(&mut self, setup: [u8; 8], data: &mut [u8]) -> Result<usize, Fault> {
            let address = u16::from_le_bytes([setup[2], setup[3]]);
            let count = self.device.control(setup, data)?;
            if setup[0] == 0x40 {
                self.writes.push(address);
                if address == CARD_STATUS && data[0] & 0x03 != 0 {
                    let stored = self
                        .device
                        .registers
                        .get(&CARD_STATUS)
                        .copied()
                        .unwrap_or(0);
                    self.device
                        .registers
                        .insert(CARD_STATUS, stored & !(data[0] & 0x03));
                }
            }
            if setup[0] == 0xC0 && address == CARD_STATUS_POLL && self.powers_up {
                data[0] |= 0x02;
            }
            Ok(count)
        }

        fn set_alternate(&mut self, _: u8, _: u8) -> Result<(), Fault> {
            Ok(())
        }

        fn pause(&mut self, _: u32) {}
    }

    #[test]
    fn usb_card_enable_skips_pci_only_steps() {
        let mut board = Board {
            powers_up: true,
            ..Board::default()
        };
        card_enable(&mut Registers::new(&mut board)).expect("card enable");
        assert!(!board.writes.contains(&PCI_ONLY));
    }

    #[test]
    fn card_enable_fails_when_power_up_is_never_reported() {
        let mut board = Board::default();
        assert_eq!(
            card_enable(&mut Registers::new(&mut board)),
            Err(Error::Poll)
        );
    }

    #[test]
    fn prepare_resets_a_card_left_running_firmware() {
        let mut board = Board {
            powers_up: true,
            ..Board::default()
        };
        board.device.registers.insert(MCUFW_CTRL, RAM_DL_SEL);
        prepare(&mut Registers::new(&mut board)).expect("prepare");
        assert!(board.writes.contains(&MCUFW_CTRL));
        assert!(board.writes.contains(&RF_CTRL));
    }

    #[test]
    fn prepare_skips_the_mcu_reset_without_running_firmware() {
        let mut board = Board::default();
        prepare(&mut Registers::new(&mut board)).expect("prepare");
        assert!(!board.writes.contains(&MCUFW_CTRL));
        assert!(board.writes.contains(&RF_CTRL));
    }
}
