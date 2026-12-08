#![no_main]
#![no_std]

use artery_panic as _;

use aboxd::madera;
use aboxd::rails::{self as codec, CODEC_1P2, CODEC_1P8, Windows};
use acpm::channel::Error as AcpmError;
use acpm::rail::{self, Rail};
use artery_abi::capability::{
    CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2, CAPABILITY_DT_REGION_3, CAPABILITY_DT_REGION_4,
    CAPABILITY_DT_REGION_5, CAPABILITY_DT_REGION_6, CAPABILITY_DT_REGION_7, CAPABILITY_DT_REGION_8,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
use eint::bank::with_pin_field;
use hsi2c::master::{BusPolicy, Error as BusError, Master as I2cMaster, Registers as I2cRegisters};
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
/// Control and data registers of the pin banks, relative to their pinctrl block. Each bank is
/// 0x20 apart in the block's bank order: gpp0 at 0x00 and gpg1 at 0xA0 in the 0x10430000 block,
/// gpp4 at 0x00 in the 0x10830000 block. A control register holds one four-bit function field per
/// pin; a data register holds one level bit per pin.
const CODEC_PINS_GPP0_CON: u64 = 0x00;
const CODEC_PINS_GPG1_CON: u64 = 0xA0;
const CODEC_PINS_GPG1_DAT: u64 = 0xA4;
const AMP_PINS_GPP4_CON: u64 = 0x00;
/// The codec SPI pins are the clock, MOSI, MISO and chip select of the bus; `spi2-bus` and
/// `spi2-cs-func` name them with function 2.
const CODEC_SPI_PINS: [u8; 4] = [4, 5, 6, 7];
const SPI_FUNCTION: u32 = 0x2;
/// Codec reset is gpg1-0, the pin the codec node names in `reset-gpios`. Function 1 is output.
const CODEC_RESET_PIN: u8 = 0;
const OUTPUT_FUNCTION: u32 = 0x1;
/// The amp I2C pins are gpp4-4 and gpp4-5, named by `hsi2c18-bus` with function 2.
const AMP_I2C_PINS: [u8; 2] = [4, 5];
const I2C_FUNCTION: u32 = 0x2;
/// The codec rails are enabled in this order and each is given this long to settle. LDO34 has a
/// 5 ms enable ramp in the stock device tree.
const CODEC_RAILS: [Rail; 2] = [CODEC_1P8, CODEC_1P2];
const RAIL_SETTLE_MS: u64 = 10;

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

fn acpm_text(error: AcpmError) -> &'static [u8] {
    match error {
        AcpmError::Memory => b"window refused",
        AcpmError::NoChannel => b"channel 2 not in the firmware table",
        AcpmError::BadTable { .. } => b"channel table malformed",
        AcpmError::QueueFull => b"request queue full",
        AcpmError::Timeout => b"no reply from the firmware",
        AcpmError::Refused(_) => b"firmware refused the request",
        AcpmError::OutOfRange => b"voltage is not a regulator step",
    }
}

fn rail_step<R>(
    kernel: &mut Kernel,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
    step: impl FnOnce(&mut codec::Codec<'_>) -> Result<R, AcpmError>,
) -> Result<R, AcpmError> {
    let windows = Windows {
        kernel,
        mailbox,
        sram,
    };
    let mut channel = codec::open(windows)?;
    step(&mut channel)
}

fn rail_refused(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    ldo: Rail,
    step: &[u8],
    error: AcpmError,
) {
    write(
        kernel,
        console,
        &[
            Part::Text(b"aboxd: "),
            Part::Text(ldo.name.as_bytes()),
            Part::Text(b" "),
            Part::Text(step),
            Part::Text(b" refused: "),
            Part::Text(acpm_text(error)),
            Part::Text(b"\n"),
        ],
    );
}

/// Sets each codec rail to its stock voltage when it is not already there, then reads all of
/// them back. The rails are powered before the codec is reached over SPI.
fn bring_up_codec_rails(
    kernel: &mut Kernel,
    console: CapabilityHandle,
    mailbox: &CapabilityHandle,
    sram: &CapabilityHandle,
) -> bool {
    for ldo in CODEC_RAILS {
        let state = match rail_step(kernel, mailbox, sram, |channel| rail::state(channel, ldo)) {
            Ok(state) => state,
            Err(error) => {
                rail_refused(kernel, console, ldo, b"read", error);
                return false;
            }
        };
        if rail::at_target(state, ldo) {
            continue;
        }
        if let Err(error) = rail_step(kernel, mailbox, sram, |channel| {
            rail::set(channel, ldo, true)
        }) {
            rail_refused(kernel, console, ldo, b"enable", error);
            return false;
        }
        let _ = kernel.wait_ms(RAIL_SETTLE_MS);
    }
    let mut ready = true;
    for ldo in CODEC_RAILS {
        match rail_step(kernel, mailbox, sram, |channel| rail::state(channel, ldo)) {
            Ok(state) => ready &= rail::at_target(state, ldo),
            Err(error) => {
                rail_refused(kernel, console, ldo, b"readback", error);
                return false;
            }
        }
    }
    ready
}

fn read_register(kernel: &mut Kernel, window: &CapabilityHandle, offset: u64) -> Option<u32> {
    let reply = kernel.region_read(window, offset, 4);
    (reply.status == 0).then_some(reply.result as u32)
}

fn write_register(kernel: &mut Kernel, window: &CapabilityHandle, offset: u64, value: u32) -> bool {
    kernel
        .region_write(window, offset, 4, u64::from(value))
        .status
        == 0
}

/// Sets the function field of each pin in a control register and reads the register back. The
/// write is true only when the read-back holds exactly the value written.
fn mux_pins(
    kernel: &mut Kernel,
    window: &CapabilityHandle,
    control: u64,
    pins: &[u8],
    function: u32,
) -> bool {
    let Some(before) = read_register(kernel, window, control) else {
        return false;
    };
    let value = pins
        .iter()
        .fold(before, |acc, pin| with_pin_field(acc, *pin, function));
    write_register(kernel, window, control, value)
        && read_register(kernel, window, control) == Some(value)
}

/// Drives the codec reset line high, which releases the codec as the stock state does. The level
/// is set before the pin becomes an output, so it never drives low on the way.
fn release_codec_reset(kernel: &mut Kernel, window: &CapabilityHandle) -> bool {
    let Some(data) = read_register(kernel, window, CODEC_PINS_GPG1_DAT) else {
        return false;
    };
    write_register(
        kernel,
        window,
        CODEC_PINS_GPG1_DAT,
        data | (1 << CODEC_RESET_PIN),
    ) && mux_pins(
        kernel,
        window,
        CODEC_PINS_GPG1_CON,
        &[CODEC_RESET_PIN],
        OUTPUT_FUNCTION,
    )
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
    codec_pins: &CapabilityHandle,
    amp_pins: &CapabilityHandle,
) -> bool {
    let spi = mux_pins(
        kernel,
        codec_pins,
        CODEC_PINS_GPP0_CON,
        &CODEC_SPI_PINS,
        SPI_FUNCTION,
    );
    report_pin_step(kernel, console, b"codec spi pins", spi);
    let reset = release_codec_reset(kernel, codec_pins);
    report_pin_step(kernel, console, b"codec reset", reset);
    let amp = mux_pins(
        kernel,
        amp_pins,
        AMP_PINS_GPP4_CON,
        &AMP_I2C_PINS,
        I2C_FUNCTION,
    );
    report_pin_step(kernel, console, b"amp i2c pins", amp);
    spi && reset && amp
}

fn hex_byte(value: u8) -> [u8; 2] {
    let digits = b"0123456789abcdef";
    [
        digits[usize::from(value >> 4)],
        digits[usize::from(value & 0xf)],
    ]
}

fn main() -> ! {
    let mut kernel = kernel();
    let console = require(&mut kernel, CAPABILITY_CONSOLE);
    let codec = require(&mut kernel, CAPABILITY_DT_REGION_1);
    let codec_usi = require(&mut kernel, CAPABILITY_DT_REGION_2);
    let amp = require(&mut kernel, CAPABILITY_DT_REGION_3);
    let amp_usi = require(&mut kernel, CAPABILITY_DT_REGION_4);

    let mailbox = require(&mut kernel, CAPABILITY_DT_REGION_5);
    let sram = require(&mut kernel, CAPABILITY_DT_REGION_6);
    let codec_pins = require(&mut kernel, CAPABILITY_DT_REGION_7);
    let amp_pins = require(&mut kernel, CAPABILITY_DT_REGION_8);
    if !route_pins(&mut kernel, console, &codec_pins, &amp_pins) {
        fail(
            &mut kernel,
            console,
            b"aboxd: bus pins not routed\n",
            EXIT_PINS,
        );
    }
    if !bring_up_codec_rails(&mut kernel, console, &mailbox, &sram) {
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

artery_program::entry!(main);
