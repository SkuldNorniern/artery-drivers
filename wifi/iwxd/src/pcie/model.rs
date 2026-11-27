use super::Error;
use super::device::Device;
use super::regs::HW_REV_TYPE_TY;

pub const MAX_CMD_ENTRIES: u32 = 256;
pub const MAX_CMD_BUFFER_BYTES: usize = 320;
pub const MAX_TFD_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub vendor: u16,
    pub device: u16,
    pub hw_type: u32,
    pub cmd_entries: u32,
    pub cmd_buffer_bytes: u32,
    pub tfd_bytes: u32,
    pub first_tb_stride: u32,
    pub rx_entries: u32,
    pub rx_buffer_bytes: u32,
}

pub const AX210: Model = Model {
    vendor: 0x8086,
    device: 0x2725,
    hw_type: HW_REV_TYPE_TY,
    cmd_entries: 128,
    cmd_buffer_bytes: 320,
    tfd_bytes: 256,
    first_tb_stride: 64,
    rx_entries: 256,
    rx_buffer_bytes: 4096,
};

pub const MODELS: &[Model] = &[AX210];

const _: () = {
    let mut row = 0;
    while row < MODELS.len() {
        let model = MODELS[row];
        assert!(model.cmd_entries <= MAX_CMD_ENTRIES);
        assert!(model.cmd_buffer_bytes as usize <= MAX_CMD_BUFFER_BYTES);
        assert!(model.tfd_bytes as usize <= MAX_TFD_BYTES);
        row += 1;
    }
};

pub fn identify(hw: &mut impl Device, table: &'static [Model]) -> Result<&'static Model, Error> {
    let word = hw.config_read(0, 4);
    if word == u32::MAX {
        return Err(Error::NoDevice);
    }
    let vendor = word as u16;
    let device = (word >> 16) as u16;
    table
        .iter()
        .find(|row| row.vendor == vendor && row.device == device)
        .ok_or(Error::UnknownDevice(word))
}
