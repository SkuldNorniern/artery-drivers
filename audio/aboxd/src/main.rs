#![no_main]
#![no_std]

use artery_panic as _;

use aboxd::madera;
use artery_abi::capability::{
    CAPABILITY_DT_REGION_1, CAPABILITY_DT_REGION_2, CAPABILITY_DT_REGION_3, CAPABILITY_DT_REGION_4,
};
use artery_abi::console::CAPABILITY_CONSOLE;
use artery_abi::wait::CapabilityHandle;
use artery_program::line::{Part, write};
use artery_program::{Kernel, exit, kernel, require, time};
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
