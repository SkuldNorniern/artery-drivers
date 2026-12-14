use crate::window::Window;
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;
use core::ptr::{read_volatile, write_volatile};

const COMMAND: u64 = 0x04;
const COMMAND_MASTER: u64 = 1 << 2;
const STATUS_REGISTER: u64 = 0x06;
const CAPABILITY_LIST_BIT: u64 = 1 << 4;
const CAPABILITY_POINTER: u64 = 0x34;
const VENDOR_CAPABILITY: u64 = 0x09;
const CFG_COMMON: u8 = 1;
const CFG_NOTIFY: u8 = 2;
const CFG_ISR: u8 = 3;
const CFG_DEVICE: u8 = 4;

const DEVICE_FEATURE_SELECT: usize = 0;
const DEVICE_FEATURE: usize = 4;
const DRIVER_FEATURE_SELECT: usize = 8;
const DRIVER_FEATURE: usize = 12;
const MSIX_CONFIG: usize = 16;
const DEVICE_STATUS: usize = 20;
const QUEUE_SELECT: usize = 22;
const QUEUE_SIZE: usize = 24;
const QUEUE_MSIX_VECTOR: usize = 26;
const QUEUE_ENABLE: usize = 28;
const QUEUE_NOTIFY_OFF: usize = 30;
const QUEUE_DESC: usize = 32;
const QUEUE_DRIVER: usize = 40;
const QUEUE_DEVICE: usize = 48;
const NO_VECTOR: u16 = 0xFFFF;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
const FEATURE_VERSION_1_HIGH: u32 = 1;

// The virtio-mmio transport, version 2. Registers are 32 bits wide and sit at these offsets from
// the start of the device's window.
const MMIO_MAGIC: usize = 0x000;
const MMIO_VERSION: usize = 0x004;
const MMIO_DEVICE_ID: usize = 0x008;
const MMIO_DEVICE_FEATURES: usize = 0x010;
const MMIO_DEVICE_FEATURES_SEL: usize = 0x014;
const MMIO_DRIVER_FEATURES: usize = 0x020;
const MMIO_DRIVER_FEATURES_SEL: usize = 0x024;
const MMIO_QUEUE_SEL: usize = 0x030;
const MMIO_QUEUE_NUM_MAX: usize = 0x034;
const MMIO_QUEUE_NUM: usize = 0x038;
const MMIO_QUEUE_READY: usize = 0x044;
const MMIO_QUEUE_NOTIFY: usize = 0x050;
const MMIO_INTERRUPT_STATUS: usize = 0x060;
const MMIO_INTERRUPT_ACK: usize = 0x064;
const MMIO_STATUS: usize = 0x070;
const MMIO_QUEUE_DESCRIPTORS: usize = 0x080;
const MMIO_QUEUE_DRIVER: usize = 0x090;
const MMIO_QUEUE_DEVICE: usize = 0x0a0;
const MMIO_CONFIG: usize = 0x100;
const MMIO_MAGIC_VALUE: u32 = 0x7472_6976;
const MMIO_VERSION_2: u32 = 2;
/// The window a version 2 device occupies, the register map and its configuration space.
pub const MMIO_WINDOW_BYTES: usize = 0x200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BusMastering,
    NoCapabilityList,
    NoModernTransport,
    RegistersDidNotMap,
    NotVersion1,
    FeaturesRefused,
    QueueTooSmall,
    NotVirtio,
    LegacyTransport,
    NoDevice,
    WrongDevice(u32),
}

impl Error {
    pub fn reason(self) -> &'static [u8] {
        match self {
            Self::BusMastering => b"bus mastering was refused",
            Self::NoCapabilityList => b"no capability list",
            Self::NoModernTransport => b"the device has no modern transport",
            Self::RegistersDidNotMap => b"registers did not map",
            Self::NotVersion1 => b"the device is not virtio 1",
            Self::FeaturesRefused => b"the device refused the features",
            Self::QueueTooSmall => b"the queue is too small",
            Self::NotVirtio => b"the window holds no virtio device",
            Self::LegacyTransport => b"virtio-mmio version 1 is refused, only version 2 is driven",
            Self::NoDevice => b"the slot holds no device",
            Self::WrongDevice(_) => b"the slot holds a different virtio device",
        }
    }
}

/// Where a queue's doorbell lives. The modern PCI notify register takes a 16-bit store; the mmio
/// QueueNotify register is 32 bits wide and takes a 32-bit store.
#[derive(Clone, Copy)]
pub struct Doorbell {
    register: *mut u8,
    wide: bool,
}

impl Doorbell {
    /// Tells the device that `queue` has new buffers.
    pub fn ring(self, queue: u16) {
        if self.wide {
            // SAFETY: the register lies inside the mmio window the transport validated at open.
            unsafe { write_volatile(self.register.cast::<u32>(), u32::from(queue)) };
        } else {
            // SAFETY: the register lies inside the notify window the PCI capability named.
            unsafe { write_volatile(self.register.cast::<u16>(), queue) };
        }
    }
}

pub struct Modern {
    pub common: Window,
    pub device: Window,
    pub isr: Option<*const u8>,
    notify: *mut u8,
    notify_multiplier: u32,
    mmio: bool,
}

#[derive(Clone, Copy)]
pub struct Queue {
    pub size: u16,
    pub descriptors: u64,
    pub driver: u64,
    pub device: u64,
}

#[derive(Default)]
struct Found {
    common: Option<(u8, u32)>,
    notify: Option<(u8, u32, u32)>,
    device: Option<(u8, u32)>,
    isr: Option<(u8, u32)>,
}

fn find(kernel: &mut Kernel, function: &CapabilityHandle) -> Option<Found> {
    let status = kernel.pci_config_read(function, STATUS_REGISTER, 2);
    if status.status != 0 || status.result & CAPABILITY_LIST_BIT == 0 {
        return None;
    }
    let mut found = Found::default();
    let mut at = kernel
        .pci_config_read(function, CAPABILITY_POINTER, 1)
        .result
        & 0xFC;
    for _ in 0..48 {
        if at < 0x40 {
            break;
        }
        let head = kernel.pci_config_read(function, at, 4).result;
        if head & 0xFF == VENDOR_CAPABILITY {
            let kind = (head >> 24) as u8;
            let bar = kernel.pci_config_read(function, at + 4, 1).result as u8;
            let offset = kernel.pci_config_read(function, at + 8, 4).result as u32;
            match kind {
                CFG_COMMON => found.common = Some((bar, offset)),
                CFG_DEVICE => found.device = Some((bar, offset)),
                CFG_ISR => found.isr = Some((bar, offset)),
                CFG_NOTIFY => {
                    let multiplier = kernel.pci_config_read(function, at + 16, 4).result as u32;
                    found.notify = Some((bar, offset, multiplier));
                }
                _ => {}
            }
        }
        at = (head >> 8) & 0xFC;
    }
    Some(found)
}

fn map_bar(kernel: &mut Kernel, function: &CapabilityHandle, bar: u8) -> Option<*mut u8> {
    let mut region = CapabilityHandle::empty();
    let mut base = 0u64;
    if kernel
        .pci_bar_region(function, u64::from(bar), &mut region)
        .status
        != 0
        || kernel.region_map(&region, &mut base).status != 0
    {
        return None;
    }
    Some(base as *mut u8)
}

/// Sets the bus-master bit, which the device needs before it may DMA.
pub fn enable_bus_master(kernel: &mut Kernel, function: &CapabilityHandle) -> Result<(), Error> {
    let command = kernel.pci_config_read(function, COMMAND, 2);
    if command.status != 0
        || kernel
            .pci_config_write(function, COMMAND, 2, command.result | COMMAND_MASTER)
            .status
            != 0
    {
        return Err(Error::BusMastering);
    }
    Ok(())
}

impl Modern {
    /// Brings the device to FEATURES_OK. `wanted_low` is the set of low feature bits the driver
    /// accepts, and the device's offer is returned. Bus mastering comes first, see
    /// `enable_bus_master`.
    pub fn open(
        kernel: &mut Kernel,
        function: &CapabilityHandle,
        wanted_low: u32,
    ) -> Result<(Self, u32), Error> {
        let found = find(kernel, function).ok_or(Error::NoCapabilityList)?;
        let (Some(common), Some(notify), Some(device)) = (found.common, found.notify, found.device)
        else {
            return Err(Error::NoModernTransport);
        };
        let (Some(common_bar), Some(notify_bar), Some(device_bar)) = (
            map_bar(kernel, function, common.0),
            map_bar(kernel, function, notify.0),
            map_bar(kernel, function, device.0),
        ) else {
            return Err(Error::RegistersDidNotMap);
        };
        let isr = found.isr.and_then(|(bar, offset)| {
            map_bar(kernel, function, bar)
                // SAFETY: the offset lies inside the BAR the capability named.
                .map(|base| unsafe { base.add(offset as usize) }.cast_const())
        });
        // SAFETY: each offset lies inside the BAR the capability named.
        let (common_window, device_window, notify_base) = unsafe {
            (
                Window {
                    base: common_bar.add(common.1 as usize),
                },
                Window {
                    base: device_bar.add(device.1 as usize),
                },
                notify_bar.add(notify.1 as usize),
            )
        };
        let modern = Self {
            common: common_window,
            device: device_window,
            isr,
            notify: notify_base,
            notify_multiplier: notify.2,
            mmio: false,
        };
        let offered_low = modern.negotiate(wanted_low)?;
        Ok((modern, offered_low))
    }

    /// Opens a version 2 virtio-mmio device through the register window `region` names. The window
    /// must be the one the device tree grants for this slot. A slot with no device is `NoDevice`, and
    /// a slot with another device type is `WrongDevice`; neither is negotiated. Version 1 is refused.
    pub fn open_mmio(
        kernel: &mut Kernel,
        region: &CapabilityHandle,
        expected_device: u32,
        wanted_low: u32,
    ) -> Result<(Self, u32), Error> {
        let mut base = 0u64;
        if kernel.region_map(region, &mut base).status != 0 {
            return Err(Error::RegistersDidNotMap);
        }
        let registers = base as *mut u8;
        let window = Window { base: registers };
        if window.read32(MMIO_MAGIC) != MMIO_MAGIC_VALUE {
            return Err(Error::NotVirtio);
        }
        if window.read32(MMIO_VERSION) != MMIO_VERSION_2 {
            return Err(Error::LegacyTransport);
        }
        let found = window.read32(MMIO_DEVICE_ID);
        if found == 0 {
            return Err(Error::NoDevice);
        }
        if found != expected_device {
            return Err(Error::WrongDevice(found));
        }
        // SAFETY: the window is the device's register map, at least `MMIO_WINDOW_BYTES` long, and
        // the configuration space starts at `MMIO_CONFIG` inside it.
        let (device, notify) = unsafe {
            (
                Window {
                    base: registers.add(MMIO_CONFIG),
                },
                registers.add(MMIO_QUEUE_NOTIFY),
            )
        };
        let modern = Self {
            common: window,
            device,
            isr: None,
            notify,
            notify_multiplier: 0,
            mmio: true,
        };
        let offered_low = modern.negotiate(wanted_low)?;
        Ok((modern, offered_low))
    }

    fn set_status(&self, status: u8) {
        if self.mmio {
            self.common.write32(MMIO_STATUS, u32::from(status));
        } else {
            self.common.write8(DEVICE_STATUS, status);
        }
    }

    fn read_status(&self) -> u8 {
        if self.mmio {
            self.common.read32(MMIO_STATUS) as u8
        } else {
            self.common.read8(DEVICE_STATUS)
        }
    }

    /// Selects one 32-bit word of the device's features and reads it.
    fn device_feature_word(&self, word: u32) -> u32 {
        if self.mmio {
            self.common.write32(MMIO_DEVICE_FEATURES_SEL, word);
            self.common.read32(MMIO_DEVICE_FEATURES)
        } else {
            self.common.write32(DEVICE_FEATURE_SELECT, word);
            self.common.read32(DEVICE_FEATURE)
        }
    }

    /// Selects one 32-bit word of the driver's accepted features and writes it.
    fn set_driver_feature_word(&self, word: u32, value: u32) {
        if self.mmio {
            self.common.write32(MMIO_DRIVER_FEATURES_SEL, word);
            self.common.write32(MMIO_DRIVER_FEATURES, value);
        } else {
            self.common.write32(DRIVER_FEATURE_SELECT, word);
            self.common.write32(DRIVER_FEATURE, value);
        }
    }

    /// The feature handshake from status 0 to FEATURES_OK. Open runs it once; a reset runs it
    /// again. Returns the device's offer of low feature bits.
    pub fn negotiate(&self, wanted_low: u32) -> Result<u32, Error> {
        self.set_status(0);
        self.set_status(STATUS_ACKNOWLEDGE);
        self.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        let offered_low = self.device_feature_word(0);
        if self.device_feature_word(1) & FEATURE_VERSION_1_HIGH == 0 {
            return Err(Error::NotVersion1);
        }
        self.set_driver_feature_word(0, offered_low & wanted_low);
        self.set_driver_feature_word(1, FEATURE_VERSION_1_HIGH);
        self.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);
        if self.read_status() & STATUS_FEATURES_OK == 0 {
            return Err(Error::FeaturesRefused);
        }
        Ok(offered_low)
    }

    /// Sets up one queue and returns its doorbell. The device must offer at least `size` entries.
    pub fn setup_queue(&self, index: u16, queue: Queue) -> Result<Doorbell, Error> {
        if self.mmio {
            return self.setup_mmio_queue(index, queue);
        }
        self.common.write16(QUEUE_SELECT, index);
        if self.common.read16(QUEUE_SIZE) < queue.size {
            return Err(Error::QueueTooSmall);
        }
        self.common.write16(QUEUE_SIZE, queue.size);
        self.common.write16(MSIX_CONFIG, NO_VECTOR);
        self.common.write16(QUEUE_MSIX_VECTOR, 0);
        self.common.write64(QUEUE_DESC, queue.descriptors);
        self.common.write64(QUEUE_DRIVER, queue.driver);
        self.common.write64(QUEUE_DEVICE, queue.device);
        let offset = usize::from(self.common.read16(QUEUE_NOTIFY_OFF));
        self.common.write16(QUEUE_ENABLE, 1);
        // SAFETY: the doorbell lies inside the notify window the capability named.
        let register = unsafe { self.notify.add(offset * self.notify_multiplier as usize) };
        Ok(Doorbell {
            register,
            wide: false,
        })
    }

    fn setup_mmio_queue(&self, index: u16, queue: Queue) -> Result<Doorbell, Error> {
        self.common.write32(MMIO_QUEUE_SEL, u32::from(index));
        if self.common.read32(MMIO_QUEUE_NUM_MAX) < u32::from(queue.size) {
            return Err(Error::QueueTooSmall);
        }
        self.common.write32(MMIO_QUEUE_NUM, u32::from(queue.size));
        self.common
            .write64(MMIO_QUEUE_DESCRIPTORS, queue.descriptors);
        self.common.write64(MMIO_QUEUE_DRIVER, queue.driver);
        self.common.write64(MMIO_QUEUE_DEVICE, queue.device);
        self.common.write32(MMIO_QUEUE_READY, 1);
        Ok(Doorbell {
            register: self.notify,
            wide: true,
        })
    }

    /// Acknowledges the device's interrupt. A PCI device clears its status on read; an mmio device
    /// clears the bits it reports once the driver writes them back.
    pub fn acknowledge(&self) {
        if self.mmio {
            let status = self.common.read32(MMIO_INTERRUPT_STATUS);
            self.common.write32(MMIO_INTERRUPT_ACK, status);
        } else if let Some(isr) = self.isr {
            // SAFETY: the ISR window is the one the PCI capability named and reading it clears it.
            let _ = unsafe { read_volatile(isr) };
        }
    }

    pub fn driver_ok(&self) {
        self.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
    }

    pub fn reset(&self) {
        self.set_status(0);
    }

    /// Reads the device status back. The device has finished a reset when this reads 0.
    pub fn status(&self) -> u8 {
        self.read_status()
    }
}
