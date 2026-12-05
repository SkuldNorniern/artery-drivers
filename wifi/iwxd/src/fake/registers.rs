use super::{Event, Fake};
use crate::pcie::regs::*;

const CLOCK_DELAY_US: u64 = 1_000;
const GATE_DELAY_US: u64 = 400;
const BOOT_DELAY_US: u64 = 30_000;
const PNVM_DELAY_US: u64 = 2_000;
const MSIX_ENABLED: u32 = UREG_CHICK_MSIX_ENABLE;

impl Fake {
    pub(super) fn register_read(&mut self, offset: u32) -> u32 {
        match offset {
            HW_REV => {
                if self.options.wrong_revision {
                    0x0000_0340
                } else {
                    HW_REV_TYPE_TY | 1
                }
            }
            HW_RF_ID => 0x0010_d000,
            HW_IF_CONFIG => {
                let stored = self.regs.get(&offset).copied().unwrap_or(0);
                if self.regs_ready() {
                    stored | HW_IF_NIC_READY
                } else {
                    stored & !HW_IF_NIC_READY
                }
            }
            RESET => {
                let stored = self.regs.get(&offset).copied().unwrap_or(0);
                if self.master_disabled {
                    stored | RESET_MASTER_DISABLED
                } else {
                    stored
                }
            }
            GP_CNTRL => {
                let stored = self.regs.get(&offset).copied().unwrap_or(0);
                if self.clock_ready {
                    stored | GP_MAC_CLOCK_READY
                } else {
                    stored & !GP_MAC_CLOCK_READY
                }
            }
            PRPH_RDAT => self.prph.get(&self.prph_address).copied().unwrap_or(0),
            MSIX_FH_INT_MASK | MSIX_HW_INT_MASK => {
                self.regs.get(&offset).copied().unwrap_or(u32::MAX)
            }
            _ => self.regs.get(&offset).copied().unwrap_or(0),
        }
    }

    fn regs_ready(&self) -> bool {
        self.gate_open && self.regs.get(&HW_IF_CONFIG).copied().unwrap_or(0) & HW_IF_NIC_READY != 0
    }

    pub(super) fn register_write(&mut self, offset: u32, value: u32) {
        match offset {
            HW_IF_CONFIG => self.write_hw_if(value),
            RESET => self.write_reset(value),
            GP_CNTRL => self.write_gp(value),
            INT | FH_INT_STATUS | MSIX_FH_INT_CAUSES | MSIX_HW_INT_CAUSES => {
                let stored = self.regs.entry(offset).or_insert(0);
                *stored &= !value;
            }
            PRPH_WADDR | PRPH_RADDR => self.prph_address = value & 0x00ff_ffff,
            PRPH_WDAT => self.write_prph(value),
            _ => {
                self.regs.insert(offset, value);
                match offset {
                    RX_FREE_WIDX_TRIGGER => {
                        self.rx.doorbell = value;
                        self.restocks.push((self.kicked, self.alive_delivered));
                    }
                    TX_WRPTR => self.ring_command_doorbell(value),
                    _ => {}
                }
            }
        }
    }

    fn write_hw_if(&mut self, value: u32) {
        if value & HW_IF_PREPARE != 0 && !self.prepare_written {
            self.prepare_written = true;
            self.schedule(GATE_DELAY_US, Event::Gate);
        }
        self.regs.insert(HW_IF_CONFIG, value);
    }

    fn write_reset(&mut self, value: u32) {
        if value & RESET_STOP_MASTER != 0 {
            self.master_disabled = true;
        }
        if value & RESET_SW != 0 {
            self.hardware_reset();
        }
        self.regs.insert(RESET, value & !RESET_SW);
    }

    fn hardware_reset(&mut self) {
        self.resets += 1;
        self.kicked = false;
        self.clock_ready = false;
        self.booted = false;
        self.gate_open = !self.options.needs_prepare;
        self.prepare_written = false;
        self.regs.insert(HW_IF_CONFIG, 0);
        self.regs.insert(GP_CNTRL, 0);
        self.events.clear();
        self.rx = Default::default();
        self.tx = Default::default();
        self.prph.clear();
    }

    fn write_gp(&mut self, value: u32) {
        let had_init = self.regs.get(&GP_CNTRL).copied().unwrap_or(0) & GP_INIT_DONE != 0;
        self.regs.insert(GP_CNTRL, value);
        if value & GP_INIT_DONE != 0 && !had_init && !self.options.clock_stuck {
            self.schedule(CLOCK_DELAY_US, Event::Clock);
        }
        if value & GP_INIT_DONE == 0 {
            self.clock_ready = false;
        }
    }

    fn mac_access(&self) -> bool {
        self.clock_ready && self.regs.get(&GP_CNTRL).copied().unwrap_or(0) & GP_MAC_ACCESS_REQ != 0
    }

    fn write_prph(&mut self, value: u32) {
        if !self.mac_access() {
            self.violations.push("peripheral write without mac access");
            return;
        }
        let address = self.prph_address;
        self.prph.insert(address, value);
        match address.checked_sub(UMAC_PRPH_OFFSET) {
            Some(UREG_CPU_INIT_RUN) if value == 1 => self.start_boot(),
            Some(UREG_DOORBELL_TO_ISR6) if value & DOORBELL_PNVM != 0 => self.start_pnvm(),
            _ => {}
        }
    }

    fn start_boot(&mut self) {
        self.kicked = true;
        if self.verify_boot() {
            self.flood_step();
            if !self.options.never_alive {
                self.booted = true;
                self.schedule(BOOT_DELAY_US, Event::Alive);
            }
        }
    }

    fn start_pnvm(&mut self) {
        if self.verify_pnvm() {
            self.schedule(PNVM_DELAY_US, Event::PnvmDone);
        }
    }

    fn device_msix(&self) -> bool {
        let chick = self
            .prph
            .get(&(UREG_CHICK + UMAC_PRPH_OFFSET))
            .copied()
            .unwrap_or(0);
        chick & MSIX_ENABLED != 0
    }

    pub(super) fn line(&self) -> bool {
        let reg = |offset: u32| self.regs.get(&offset).copied().unwrap_or(0);
        let mask = |offset: u32| self.regs.get(&offset).copied().unwrap_or(u32::MAX);
        if self.device_msix() {
            reg(MSIX_FH_INT_CAUSES) & !mask(MSIX_FH_INT_MASK) != 0
                || reg(MSIX_HW_INT_CAUSES) & !mask(MSIX_HW_INT_MASK) != 0
        } else {
            reg(INT) & reg(INT_MASK) != 0
        }
    }

    pub(super) fn raise(&mut self, receive: bool, alive: bool) {
        if self.device_msix() {
            if receive {
                *self.regs.entry(MSIX_FH_INT_CAUSES).or_insert(0) |= MSIX_FH_RX_QUEUE0;
            }
            if alive {
                *self.regs.entry(MSIX_HW_INT_CAUSES).or_insert(0) |= MSIX_HW_ALIVE;
            }
        } else {
            let mut bits = 0;
            if receive {
                bits |= INT_FH_RX;
            }
            if alive {
                bits |= INT_ALIVE;
            }
            *self.regs.entry(INT).or_insert(0) |= bits;
        }
    }

    pub(super) fn assert_error(&mut self) {
        if self.device_msix() {
            *self.regs.entry(MSIX_HW_INT_CAUSES).or_insert(0) |= MSIX_HW_SW_ERR;
        } else {
            *self.regs.entry(INT).or_insert(0) |= INT_SW_ERR;
        }
    }
}
