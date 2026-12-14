#![cfg_attr(not(test), no_std)]

pub mod madera;
pub mod pins;

#[cfg(target_os = "artery")]
use artery_panic as _;

use crate::pins::Register;
use artery_abi::capability::{
    CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2, CAPABILITY_DT_REGION_3, CAPABILITY_DT_REGION_4,
    CAPABILITY_DT_REGION_5, CAPABILITY_DT_REGION_6,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::service::capability_service_connector;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use hsi2c::master::{BusPolicy, Error as BusError, Master as I2cMaster, Registers as I2cRegisters};
use powerport::client::{exchange, open_session};
use powerport::message::{Rail, Reply, Request};
use usispi::master::{Error as SpiError, Master as SpiMaster, Registers as SpiRegisters};

/// Function bits of the USI control register, one per port function.
const USI_MODE_SPI: u32 = 1 << 1;
const USI_MODE_I2C: u32 = 1 << 2;
const SPI_PRESCALER: u8 = 0x3f;
/// MAX98512 revision register, sent big-endian as the two-byte register address.
const AMP_REVISION: [u8; 2] = [0x04, 0x02];
/// The amp bus node sets neither `samsung,reset-before-trans` nor `samsung,stop-after-trans`.
const AMP_BUS: BusPolicy = BusPolicy {
    reset_before_message: false,
    stop_after_message: false,
};
const AMP_LEFT: u8 = 0x39;
const AMP_RIGHT: u8 = 0x3a;

const EXIT_SPI_MODE: i32 = 10;
const EXIT_I2C_MODE: i32 = 11;
const EXIT_CODEC_READ: i32 = 12;
const EXIT_AMP_READ: i32 = 13;
const EXIT_RAILS: i32 = 14;
const EXIT_PINS: i32 = 15;
/// The first connector slot, which the supervisor wires to the power service.
const POWER_CONNECTOR: u32 = match capability_service_connector(1) {
    Some(capability) => capability,
    None => panic!("the first connector slot has no capability"),
};

struct Region<'a> {
    kernel: &'a mut Kernel,
    window: &'a CapabilityHandle,
}

impl SpiRegisters for Region<'_> {
    fn get(&mut self, offset: u32) -> Option<u32> {
        let reply = self.kernel.region_read(self.window, u64::from(offset), 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn put(&mut self, offset: u32, value: u32) -> bool {
        self.kernel
            .region_write(self.window, u64::from(offset), 4, u64::from(value))
            .status
            == 0
    }
}

impl I2cRegisters for Region<'_> {
    fn get(&mut self, offset: u32) -> Option<u32> {
        SpiRegisters::get(self, offset)
    }

    fn put(&mut self, offset: u32, value: u32) -> bool {
        SpiRegisters::put(self, offset, value)
    }
}

fn clock() -> u64 {
    time::monotonic_ns().unwrap_or(u64::MAX)
}

fn fail(kernel: &mut Kernel, console: CapabilityHandle, message: &[u8], status: i32) -> ! {
    write(kernel, console, &[Part::Text(message)]);
    exit(kernel, status)
}

/// Writes the USI control register that selects the function of its port and reads it back.
fn select_function(kernel: &mut Kernel, usi: &CapabilityHandle, mode: u32) -> bool {
    let written = kernel.region_write(usi, 0, 4, u64::from(mode)).status == 0;
    let reply = kernel.region_read(usi, 0, 4);
    written && reply.status == 0 && (reply.result as u32) & mode == mode
}

fn read_codec_id(kernel: &mut Kernel, window: &CapabilityHandle) -> Result<u16, SpiError> {
    let mut master = SpiMaster::new(Region { kernel, window }, clock);
    master.start(SPI_PRESCALER)?;
    let mut frame = madera::read_frame(madera::SILICON_ID);
    master.exchange(&mut frame)?;
    Ok(madera::value(&frame))
}

fn read_amp_revisions(kernel: &mut Kernel, window: &CapabilityHandle) -> Result<[u8; 2], BusError> {
    let mut master = I2cMaster::new(Region { kernel, window }, clock, AMP_BUS);
    master.start()?;
    let mut revisions = [0u8; 2];
    for (slot, address) in revisions.iter_mut().zip([AMP_LEFT, AMP_RIGHT]) {
        master.send(address, &AMP_REVISION, false)?;
        let mut byte = [0u8; 1];
        master.receive(address, &mut byte, true)?;
        *slot = byte[0];
    }
    Ok(revisions)
}

/// Asks the power service for one rail step and returns the rail state it reports. `None` when the
/// service refused or did not answer, after the refusal is logged.
fn rail_step(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    session: &CapabilityHandle,
    step: &[u8],
    request: Request,
) -> Option<bool> {
    match exchange(kernel, session, request) {
        Some(Reply::Set { on, .. } | Reply::State { on, .. }) => Some(on),
        reply => {
            let reason = match reply {
                Some(Reply::Refused(refusal)) => refusal.text(),
                _ => b"no answer from powerd",
            };
            write(
                kernel,
                console,
                &[
                    Part::Text(b"aboxd: codec rails "),
                    Part::Text(step),
                    Part::Text(b" refused: "),
                    Part::Text(reason),
                    Part::Text(b"\n"),
                ],
            );
            None
        }
    }
}

/// Asks the power service for the codec rails, which it enables in order, and reads both back.
fn bring_up_codec_rails(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    session: &CapabilityHandle,
) -> bool {
    let enabled = rail_step(
        kernel,
        console,
        session,
        b"enable",
        Request::Set {
            rail: Rail::CodecLdo34,
            on: true,
        },
    ) == Some(true);
    enabled
        && [Rail::CodecLdo33, Rail::CodecLdo34]
            .into_iter()
            .all(|rail| {
                rail_step(
                    kernel,
                    console,
                    session,
                    b"readback",
                    Request::State { rail },
                ) == Some(true)
            })
}

/// The two pinctrl windows, adapted to the register access the pins module needs.
struct Pinctrl<'a> {
    kernel: &'a mut Kernel,
    codec: &'a CapabilityHandle,
    amp: &'a CapabilityHandle,
}

impl Pinctrl<'_> {
    fn window(&self, register: Register) -> CapabilityHandle {
        match register.block {
            pins::Block::Codec => *self.codec,
            pins::Block::Amp => *self.amp,
        }
    }
}

impl pins::Registers for Pinctrl<'_> {
    fn get(&mut self, register: Register) -> Option<u32> {
        let window = self.window(register);
        let reply = self.kernel.region_read(&window, register.offset, 4);
        (reply.status == 0).then_some(reply.result as u32)
    }

    fn put(&mut self, register: Register, value: u32) -> bool {
        let window = self.window(register);
        self.kernel
            .region_write(&window, register.offset, 4, u64::from(value))
            .status
            == 0
    }
}

fn report_pin_step(kernel: &mut Kernel, console: CapabilityHandle, step: &[u8], routed: bool) {
    let outcome: &[u8] = if routed {
        b" routed\n"
    } else {
        b" not routed\n"
    };
    write(
        kernel,
        console,
        &[
            Part::Text(b"aboxd: "),
            Part::Text(step),
            Part::Text(outcome),
        ],
    );
}

/// Routes the codec SPI pins, releases the codec reset and routes the amp I2C pins.
fn route_pins(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    codec: &CapabilityHandle,
    amp: &CapabilityHandle,
) -> bool {
    let spi = pins::mux(
        &mut Pinctrl {
            kernel: &mut *kernel,
            codec,
            amp,
        },
        pins::CODEC_GPP0_CON,
        &pins::CODEC_SPI_PINS,
        pins::SPI_FUNCTION,
    );
    report_pin_step(kernel, console, b"codec spi pins", spi);
    let reset = pins::release_codec_reset(&mut Pinctrl {
        kernel: &mut *kernel,
        codec,
        amp,
    });
    report_pin_step(kernel, console, b"codec reset", reset);
    let amp_pins = pins::mux(
        &mut Pinctrl {
            kernel: &mut *kernel,
            codec,
            amp,
        },
        pins::AMP_GPP4_CON,
        &pins::AMP_I2C_PINS,
        pins::I2C_FUNCTION,
    );
    report_pin_step(kernel, console, b"amp i2c pins", amp_pins);
    spi && reset && amp_pins
}

fn hex_byte(value: u8) -> [u8; 2] {
    let digits = b"0123456789abcdef";
    [
        digits[usize::from(value >> 4)],
        digits[usize::from(value & 0xf)],
    ]
}

pub fn run() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let codec = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let codec_usi = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let amp = require(&mut kernel, CAPABILITY_DT_REGION_3);
    let amp_usi = require(&mut kernel, CAPABILITY_DT_REGION_4);

    let codec_pins = require(&mut kernel, CAPABILITY_DT_REGION_5);
    let amp_pins = require(&mut kernel, CAPABILITY_DT_REGION_6);
    let power = require(&mut kernel, POWER_CONNECTOR);
    let Some(power_session) = open_session(&mut kernel, &power) else {
        fail(
            &mut kernel,
            console,
            b"aboxd: power service did not open a session\n",
            EXIT_RAILS,
        );
    };
    if !route_pins(&mut kernel, console, &codec_pins, &amp_pins) {
        fail(
            &mut kernel,
            console,
            b"aboxd: bus pins not routed\n",
            EXIT_PINS,
        );
    }
    if !bring_up_codec_rails(&mut kernel, console, &power_session) {
        fail(
            &mut kernel,
            console,
            b"aboxd: codec rails not at target\n",
            EXIT_RAILS,
        );
    }

    if !select_function(&mut kernel, &codec_usi, USI_MODE_SPI) {
        fail(
            &mut kernel,
            console,
            b"aboxd: codec port not switched to spi\n",
            EXIT_SPI_MODE,
        );
    }
    match read_codec_id(&mut kernel, &codec) {
        Ok(id) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"cs47l93: id 0x"),
                    Part::Hex4(id),
                    Part::Text(b"\n"),
                ],
            );
        }
        Err(_) => fail(
            &mut kernel,
            console,
            b"cs47l93: no answer on spi\n",
            EXIT_CODEC_READ,
        ),
    }

    if !select_function(&mut kernel, &amp_usi, USI_MODE_I2C) {
        fail(
            &mut kernel,
            console,
            b"aboxd: amp port not switched to i2c\n",
            EXIT_I2C_MODE,
        );
    }
    match read_amp_revisions(&mut kernel, &amp) {
        Ok([left, right]) => {
            write(
                &mut kernel,
                console,
                &[
                    Part::Text(b"max98512: rev 0x"),
                    Part::Text(&hex_byte(left)),
                    Part::Text(b" L / 0x"),
                    Part::Text(&hex_byte(right)),
                    Part::Text(b" R\n"),
                ],
            );
        }
        Err(_) => fail(
            &mut kernel,
            console,
            b"max98512: revision not read\n",
            EXIT_AMP_READ,
        ),
    }
    exit(&mut kernel, 0)
}
