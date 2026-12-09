use crate::window::Window;
use artery_abi::wait::CapabilityHandle;
use artery_program::Kernel;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BusMastering,
    NoCapabilityList,
    NoModernTransport,
    RegistersDidNotMap,
    NotVersion1,
    FeaturesRefused,
    QueueTooSmall,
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
        }
    }
}

pub struct Modern {
    pub common: Window,
    pub device: Window,
    pub isr: Option<*const u8>,
    notify: *mut u8,
    notify_multiplier: u32,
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
    /// accepts; the device's offer is returned with it. Bus mastering comes first, see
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
        };
        let offered_low = modern.negotiate(wanted_low)?;
        Ok((modern, offered_low))
    }

    /// The feature handshake from status 0 to FEATURES_OK. Open runs it once; a reset runs it
    /// again. Returns the device's offer of low feature bits.
    pub fn negotiate(&self, wanted_low: u32) -> Result<u32, Error> {
        self.common.write8(DEVICE_STATUS, 0);
        self.common.write8(DEVICE_STATUS, STATUS_ACKNOWLEDGE);
        self.common
            .write8(DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        self.common.write32(DEVICE_FEATURE_SELECT, 0);
        let offered_low = self.common.read32(DEVICE_FEATURE);
        self.common.write32(DEVICE_FEATURE_SELECT, 1);
        if self.common.read32(DEVICE_FEATURE) & FEATURE_VERSION_1_HIGH == 0 {
            return Err(Error::NotVersion1);
        }
        self.common.write32(DRIVER_FEATURE_SELECT, 0);
        self.common
            .write32(DRIVER_FEATURE, offered_low & wanted_low);
        self.common.write32(DRIVER_FEATURE_SELECT, 1);
        self.common.write32(DRIVER_FEATURE, FEATURE_VERSION_1_HIGH);
        self.common.write8(
            DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK,
        );
        if self.common.read8(DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err(Error::FeaturesRefused);
        }
        Ok(offered_low)
    }

    /// Sets up queue 0 and returns its doorbell. The queue must hold at least `size` entries.
    pub fn setup_queue(&self, index: u16, queue: Queue) -> Result<*mut u16, Error> {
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
        Ok(unsafe { self.notify.add(offset * self.notify_multiplier as usize) }.cast::<u16>())
    }

    pub fn driver_ok(&self) {
        self.common.write8(
            DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
    }

    pub fn reset(&self) {
        self.common.write8(DEVICE_STATUS, 0);
    }

    /// Reads the device status back. The device has finished a reset when this reads 0.
    pub fn status(&self) -> u8 {
        self.common.read8(DEVICE_STATUS)
    }
}
