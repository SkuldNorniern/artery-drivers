use crate::error::Error;
use crate::regs::Write;
use crate::transport::Transport;
use crate::wmi::Wmi;
use core::array::from_fn;

pub const COUNT: usize = 4;
const DCU_MASK: u32 = 0x1000;
const LOCAL_IFS: u32 = 0x1040;
const RETRY_LIMIT: u32 = 0x1080;
const CHANNEL_TIME: u32 = 0x10C0;
const DCU_MISC: u32 = 0x1100;
const QCU_MISC: u32 = 0x09C0;
const QCU_MISC_EARLY_TERMINATION: u32 = 0x800;
const DCU_MISC_BACKOFF_ENABLE: u32 = 0x1000;
const DCU_MISC_FRAGMENT_WAIT: u32 = 0x100;
const DCU_MISC_VALUE: u32 = DCU_MISC_BACKOFF_ENABLE | DCU_MISC_FRAGMENT_WAIT | 0x2;
const CHANNEL_TIME_ENABLE: u32 = 0x0010_0000;
const CHANNEL_TIME_MASK: u32 = 0x000F_FFFF;
const STATION_SHORT_RETRY: u32 = 32 << 8;
const STATION_LONG_RETRY: u32 = 32 << 14;
const SHORT_RETRY: u32 = 10;
const FIRST_DCU: usize = 10;
const INTERRUPT_S0: u32 = 0x00A4;
const INTERRUPT_S1: u32 = 0x00A8;
const INTERRUPT_S2: u32 = 0x00AC;
const MAX_CW: u32 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parameters {
    pub aifs: u32,
    pub cw_min: u32,
    pub cw_max: u32,
    pub burst_us: u32,
}

pub const DEFAULTS: [Parameters; COUNT] = [
    Parameters {
        aifs: 7,
        cw_min: 15,
        cw_max: 1023,
        burst_us: 0,
    },
    Parameters {
        aifs: 3,
        cw_min: 15,
        cw_max: 1023,
        burst_us: 0,
    },
    Parameters {
        aifs: 2,
        cw_min: 7,
        cw_max: 15,
        burst_us: 94 * 32,
    },
    Parameters {
        aifs: 2,
        cw_min: 3,
        cw_max: 7,
        burst_us: 47 * 32,
    },
];

fn round_window(value: u32) -> u32 {
    let wanted = value.min(MAX_CW);
    let mut window = 1;
    while window < wanted {
        window = (window << 1) | 1;
    }
    window
}

fn lane(register: u32, queue: usize) -> u32 {
    register + 4 * queue as u32
}

pub fn program<T: Transport>(wmi: &mut Wmi<T>) -> Result<(), Error> {
    let masks: [Write; FIRST_DCU] = from_fn(|queue| Write {
        address: lane(DCU_MASK, queue),
        value: 1 << queue,
    });
    wmi.write(masks)?;
    for (queue, settings) in DEFAULTS.iter().enumerate() {
        let burst = settings.burst_us;
        wmi.write([
            Write {
                address: lane(LOCAL_IFS, queue),
                value: round_window(settings.cw_min / 2)
                    | round_window(settings.cw_max) << 10
                    | settings.aifs << 20,
            },
            Write {
                address: lane(RETRY_LIMIT, queue),
                value: STATION_SHORT_RETRY | STATION_LONG_RETRY | SHORT_RETRY,
            },
            Write {
                address: lane(QCU_MISC, queue),
                value: QCU_MISC_EARLY_TERMINATION,
            },
            Write {
                address: lane(DCU_MISC, queue),
                value: DCU_MISC_VALUE,
            },
            Write {
                address: lane(CHANNEL_TIME, queue),
                value: (burst & CHANNEL_TIME_MASK)
                    | if burst != 0 { CHANNEL_TIME_ENABLE } else { 0 },
            },
        ])?;
    }
    let mask = (1u32 << COUNT) - 1;
    wmi.write([
        Write {
            address: INTERRUPT_S0,
            value: mask << 16,
        },
        Write {
            address: INTERRUPT_S1,
            value: mask << 16,
        },
        Write {
            address: INTERRUPT_S2,
            value: 0,
        },
    ])
}
