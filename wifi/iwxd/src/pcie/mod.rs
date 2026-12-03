pub mod boot;
pub mod command;
pub mod context;
pub mod device;
pub mod dma;
pub mod interrupt;
pub mod model;
pub mod nic;
pub mod plan;
pub mod power;
pub mod regs;
pub mod rx;

use crate::firmware;
use device::Device;
use dma::Dma;

pub trait Hardware: Device + Dma {}

impl<T: Device + Dma> Hardware for T {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoDevice,
    WrongDevice(u32),
    NoPowerManagement,
    NotD0(u32),
    DecodeOff,
    NotReady,
    ClockStuck,
    BusMaster,
    NoInterrupt,
    Dma(dma::Error),
    Rx(rx::Error),
    Fault,
    UnknownDevice(u32),
    Timeout,
    Clock,
    AliveRefused(u16),
    AliveShape(usize),
    PnvmShape,
    QueueFull,
    TooLarge,
    Mismatch(u16),
    Firmware(firmware::Error),
    Rejected(u32),
    Version(u8),
    Shape(usize),
    NoAddress,
    NotTuned,
    NotBound,
    Busy,
}

impl Error {
    pub const fn reason(&self) -> &'static [u8] {
        match self {
            Self::NoDevice => b"registers read all ones",
            Self::WrongDevice(_) => b"hardware revision is not AX210",
            Self::NoPowerManagement => b"no power management capability",
            Self::NotD0(_) => b"function is not in d0",
            Self::DecodeOff => b"memory decoding is off",
            Self::NotReady => b"card did not hand over ownership",
            Self::ClockStuck => b"mac clock did not stabilise",
            Self::BusMaster => b"bus mastering was refused",
            Self::NoInterrupt => b"no message interrupt enabled",
            Self::Dma(_) => b"dma memory was refused",
            Self::Rx(_) => b"receive ring held a bad descriptor",
            Self::Fault => b"device raised an error interrupt",
            Self::Timeout => b"no answer from firmware",
            Self::Clock => b"monotonic clock cannot be read",
            Self::UnknownDevice(_) => b"no driver model for this pci device",
            Self::AliveRefused(_) => b"firmware reported failure",
            Self::AliveShape(_) => b"alive notification has an unknown size",
            Self::PnvmShape => b"pnvm image shape is not supported",
            Self::Firmware(_) => b"firmware image invalid",
            Self::QueueFull => b"command queue is full",
            Self::TooLarge => b"command payload is too large",
            Self::Mismatch(_) => b"response matches no command",
            Self::Rejected(_) => b"firmware refused the command",
            Self::Version(_) => b"command version is not supported",
            Self::Shape(_) => b"response has an unexpected size",
            Self::NoAddress => b"no valid hardware address",
            Self::NotTuned => b"no channel was set before the join",
            Self::NotBound => b"no access point is bound",
            Self::Busy => b"a join or scan is already running",
        }
    }

    pub const fn detail(&self) -> Option<u32> {
        match self {
            Self::WrongDevice(value) | Self::NotD0(value) | Self::UnknownDevice(value) => {
                Some(*value)
            }
            Self::Rejected(value) => Some(*value),
            Self::AliveRefused(value) | Self::Mismatch(value) => Some(*value as u32),
            Self::AliveShape(value) | Self::Shape(value) => Some(*value as u32),
            Self::Version(value) => Some(*value as u32),
            _ => None,
        }
    }
}

impl From<dma::Error> for Error {
    fn from(error: dma::Error) -> Self {
        Self::Dma(error)
    }
}

impl From<firmware::Error> for Error {
    fn from(error: firmware::Error) -> Self {
        Self::Firmware(error)
    }
}

impl From<rx::Error> for Error {
    fn from(error: rx::Error) -> Self {
        Self::Rx(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Frame, Options};
    use crate::firmware::pnvm::Pnvm;
    use crate::firmware::ucode::Ucode;
    use crate::pcie::boot::{self, start};
    use crate::pcie::dma::{Arena, CHUNK_LIMIT, Error as DmaError};
    use crate::pcie::interrupt::Mode;
    use crate::pcie::regs::{GIO_REG, GIO_REG_L0S_DISABLED, GP_INIT_DONE, GP_MAC_CLOCK_READY};
    use crate::pcie::rx::PACKET_MAX;
    use crate::synthetic;

    const BUDGET: u32 = 16 << 20;
    const ONE_SLICE_US: u64 = 10_000;

    fn boot_with(options: Options, bytes: &[u8]) -> (Fake, Result<boot::Running, Error>, Arena) {
        let mut fake = Fake::new(options);
        let mut arena = Arena::new(BUDGET);
        let ucode = Ucode::parse(bytes).unwrap();
        let result = start(&mut fake, &mut arena, &ucode);
        (fake, result, arena)
    }

    fn alive(options: Options) -> (Fake, boot::Running, Arena) {
        let (fake, result, arena) = boot_with(options, &synthetic::ucode());
        (fake, result.unwrap(), arena)
    }

    const STEPS: &[&[u8]] = &[
        b"pci-id",
        b"power",
        b"decode",
        b"hw-rev",
        b"reset",
        b"bus-master",
        b"interrupt-mode",
        b"mac-clock",
        b"interrupt-config",
        b"firmware-sections-mapped",
        b"context-info-written",
        b"kick",
        b"alive-interrupt",
        b"alive",
    ];

    #[test]
    fn firmware_sections_and_loader_reach_the_device_intact_over_msi() {
        let (fake, running, arena) = alive(Options::synthetic());
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert_eq!(fake.verified_sections, 4);
        assert!(fake.verified_loader);
        assert_eq!(running.interrupts.mode, Mode::Msi);
        assert!(arena.reserved() > CHUNK_LIMIT);
        assert!(arena.reserved() <= BUDGET);
    }

    #[test]
    fn alive_is_delivered_through_the_interrupt_and_acknowledged() {
        let (fake, _, _) = alive(Options::synthetic());
        assert!(fake.acknowledgements >= 1);
        assert!(fake.alive_delivered);
    }

    #[test]
    fn firmware_owned_card_is_reset_through_the_prepare_handshake() {
        let options = Options {
            needs_prepare: true,
            ..Options::synthetic()
        };
        let (fake, _, _) = alive(options);
        assert!(fake.violations.is_empty());
        assert!(fake.resets >= 1);
    }

    #[test]
    fn non_ax210_revision_is_refused_before_any_reset() {
        let options = Options {
            wrong_revision: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::WrongDevice(0x340));
        assert_eq!(fake.resets, 0);
    }

    #[test]
    fn mac_clock_that_never_stabilises_is_reported_as_clock_stuck() {
        let options = Options {
            clock_stuck: true,
            ..Options::synthetic()
        };
        let (_, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::ClockStuck);
    }

    #[test]
    fn silence_after_the_kick_times_out_at_the_wait_limit() {
        let options = Options {
            never_alive: true,
            ..Options::synthetic()
        };
        let (mut fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert!(fake.now_us().unwrap() >= u64::from(boot::WAIT_US));
    }

    #[test]
    fn firmware_failure_status_is_refused_and_not_treated_as_alive() {
        let options = Options {
            alive_status: 0xdead,
            ..Options::synthetic()
        };
        let (_, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::AliveRefused(0xdead));
    }

    #[test]
    fn dma_fetch_without_bus_mastering_is_a_violation_and_never_alive() {
        let options = Options {
            bus_master_ignored: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert!(fake.violations.contains(&"dma read without bus master"));
    }

    #[test]
    fn section_larger_than_one_pool_chunk_is_refused_as_dma_too_large() {
        let big = vec![9u8; CHUNK_LIMIT as usize + 1];
        let bytes = synthetic::container(&[
            synthetic::section(19, 0, &big),
            synthetic::tlv(52, synthetic::LOADER),
        ]);
        let (_, result, _) = boot_with(Options::synthetic(), &bytes);
        assert_eq!(result.unwrap_err(), Error::Dma(DmaError::TooLarge));
    }

    #[test]
    fn manifest_dma_budget_is_enforced_at_bring_up() {
        let mut fake = Fake::new(Options::synthetic());
        let mut arena = Arena::new(512 << 10);
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        let result = start(&mut fake, &mut arena, &ucode);
        assert_eq!(result.unwrap_err(), Error::Dma(DmaError::Budget));
    }

    #[test]
    fn refused_pool_allocation_stops_bring_up() {
        let options = Options {
            allocation_limit: 1,
            ..Options::synthetic()
        };
        let (_, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Dma(DmaError::Refused));
    }

    #[test]
    fn continuous_pnvm_is_one_contiguous_copy_of_both_chunks() {
        let bytes = synthetic::ucode_with(false);
        let (mut fake, result, mut arena) = boot_with(Options::synthetic(), &bytes);
        let mut running = result.unwrap();
        assert!(running.needs_pnvm());
        let ucode = Ucode::parse(&bytes).unwrap();
        let image = synthetic::pnvm();
        let pnvm = Pnvm::parse(&image, running.pnvm_target()).unwrap();
        running
            .load_pnvm(&mut fake, &mut arena, &ucode, &pnvm)
            .unwrap();
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert_eq!(
            fake.pnvm.unwrap().len(),
            synthetic::pnvm_chunks().concat().len()
        );
    }

    #[test]
    fn fragmented_pnvm_delivers_the_same_bytes_as_continuous() {
        let options = Options {
            fragmented: true,
            ..Options::synthetic()
        };
        let bytes = synthetic::ucode();
        let (mut fake, result, mut arena) = boot_with(options, &bytes);
        let mut running = result.unwrap();
        let ucode = Ucode::parse(&bytes).unwrap();
        let image = synthetic::pnvm();
        let pnvm = Pnvm::parse(&image, running.pnvm_target()).unwrap();
        running
            .load_pnvm(&mut fake, &mut arena, &ucode, &pnvm)
            .unwrap();
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert_eq!(fake.pnvm.unwrap(), synthetic::pnvm_chunks().concat());
    }

    #[test]
    fn continuous_pnvm_with_other_than_two_chunks_is_refused() {
        let bytes = synthetic::ucode_with(false);
        let (mut fake, result, mut arena) = boot_with(Options::synthetic(), &bytes);
        let mut running = result.unwrap();
        let ucode = Ucode::parse(&bytes).unwrap();
        let mut image = synthetic::pnvm_sku(synthetic::SKU);
        for entry in synthetic::pnvm_section(1, synthetic::MAC_TYPE, synthetic::RF_ID, &[&[1; 8]]) {
            image.extend(entry);
        }
        let pnvm = Pnvm::parse(&image, running.pnvm_target()).unwrap();
        assert_eq!(
            running
                .load_pnvm(&mut fake, &mut arena, &ucode, &pnvm)
                .unwrap_err(),
            Error::PnvmShape
        );
    }

    #[test]
    fn pnvm_is_not_needed_when_the_firmware_reports_no_sku() {
        let options = Options {
            sku: [0; 3],
            ..Options::synthetic()
        };
        let (_, running, _) = alive(options);
        assert!(!running.needs_pnvm());
    }

    #[test]
    fn receive_ring_keeps_delivering_past_the_posted_buffers() {
        let (mut fake, mut running, _) = alive(Options::synthetic());
        let mut buffer = [0u8; PACKET_MAX];
        for round in 0..700u16 {
            fake.push_notification(Frame {
                group: 3,
                command: 7,
                sequence: 0x8000 | round,
                payload: round.to_le_bytes().to_vec(),
            });
            let packet = boot::wait_for(
                &mut fake,
                &running.interrupts,
                &mut running.rx,
                (3, 7),
                &mut buffer,
            )
            .unwrap();
            assert_eq!(packet.sequence, 0x8000 | round);
            assert_eq!(&buffer[..2], &round.to_le_bytes());
        }
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
        assert!(fake.closed_buffers() > 700);
    }

    #[test]
    fn several_frames_in_one_buffer_are_delivered_in_order() {
        let (mut fake, mut running, _) = alive(Options::synthetic());
        let frames: Vec<Frame> = (0..4u8)
            .map(|index| Frame {
                group: 1,
                command: index,
                sequence: 0x8000 + u16::from(index),
                payload: vec![index; 10 + usize::from(index) * 50],
            })
            .collect();
        fake.push_batch(frames);
        let mut buffer = [0u8; PACKET_MAX];
        for index in 0..4u8 {
            let packet = boot::wait_for(
                &mut fake,
                &running.interrupts,
                &mut running.rx,
                (1, index),
                &mut buffer,
            )
            .unwrap();
            assert_eq!(packet.bytes, 10 + usize::from(index) * 50);
            assert!(buffer[..packet.bytes].iter().all(|byte| *byte == index));
        }
    }

    #[test]
    fn error_interrupt_after_alive_is_reported_as_a_fault() {
        let (mut fake, mut running, _) = alive(Options::synthetic());
        fake.fault_after(1_000);
        let mut buffer = [0u8; PACKET_MAX];
        let result = boot::wait_for(
            &mut fake,
            &running.interrupts,
            &mut running.rx,
            (9, 9),
            &mut buffer,
        );
        assert_eq!(result.unwrap_err(), Error::Fault);
    }

    #[test]
    fn stop_resets_the_function_and_masks_interrupts() {
        let (mut fake, running, _) = alive(Options::synthetic());
        let before = fake.resets;
        running.stop(&mut fake).unwrap();
        assert_eq!(fake.resets, before + 1);
        assert!(!fake.wait_interrupt(1_000));
    }

    #[test]
    fn unreadable_clock_fails_bring_up_instead_of_spinning() {
        let options = Options {
            clock_lost: true,
            ..Options::synthetic()
        };
        let (_, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Clock);
    }

    #[test]
    fn bring_up_steps_report_in_order_and_each_reports_ok() {
        let (fake, _, _) = alive(Options::synthetic());
        let steps: Vec<&[u8]> = fake.reports.iter().map(|(step, _)| *step).collect();
        assert_eq!(steps, STEPS);
        assert!(
            fake.reports
                .iter()
                .all(|(_, outcome)| *outcome == &b"ok"[..])
        );
    }

    #[test]
    fn refused_step_is_the_last_report_line() {
        let options = Options {
            wrong_revision: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert!(matches!(result, Err(Error::WrongDevice(_))));
        let (step, outcome) = *fake.reports.last().unwrap();
        assert_eq!(step, &b"hw-rev"[..]);
        assert_ne!(outcome, &b"ok"[..]);
    }

    #[test]
    fn silence_after_the_kick_is_reported_as_the_alive_step_then_halt() {
        let options = Options {
            never_alive: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        let n = fake.reports.len();
        assert_eq!(fake.reports[n - 2], (&b"alive"[..], &b"timeout"[..]));
        assert_eq!(fake.reports[n - 1], (&b"halt"[..], &b"ok"[..]));
    }

    #[test]
    fn function_in_d3_is_refused_before_any_register_is_read() {
        let options = Options {
            start_in_d3: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::NotD0(3));
        assert_eq!(
            fake.reports,
            [
                (&b"pci-id"[..], &b"ok"[..]),
                (&b"power"[..], &b"function is not in d0"[..]),
            ]
        );
    }

    #[test]
    fn memory_decode_off_is_refused_at_the_decode_step() {
        let options = Options {
            memory_decode_off: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::DecodeOff);
        assert_eq!(
            fake.reports.last(),
            Some(&(&b"decode"[..], &b"memory decoding is off"[..]))
        );
    }

    #[test]
    fn function_refused_in_d3_starts_after_a_function_level_reset() {
        let options = Options {
            start_in_d3: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert!(result.is_err());
        let mut fake = fake.function_level_reset();
        let mut arena = Arena::new(BUDGET);
        let bytes = synthetic::ucode();
        let ucode = Ucode::parse(&bytes).unwrap();
        let running = start(&mut fake, &mut arena, &ucode);
        assert!(running.is_ok(), "{:?}", running.err());
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    }

    #[test]
    fn receive_flood_is_acknowledged_while_the_driver_drains_it() {
        let options = Options {
            never_alive: true,
            flood: 4096,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert!(fake.acknowledgements > 0);
    }

    #[test]
    fn blank_completion_flood_is_acknowledged_while_the_driver_drains_it() {
        let options = Options {
            never_alive: true,
            flood: 4096,
            flood_blank: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert!(fake.acknowledgements > 0);
    }

    #[test]
    fn failed_bring_up_clears_pci_bus_master_enable() {
        let options = Options {
            never_alive: true,
            ..Options::synthetic()
        };
        let (mut fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        assert_eq!(fake.config_read(0x04, 2) & (1 << 2), 0);
        assert!(fake.resets >= 1);
    }

    #[test]
    fn refused_alive_is_reported_as_an_error_outcome_before_the_halt() {
        let options = Options {
            alive_status: 0x0bad,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert!(matches!(result, Err(Error::AliveRefused(_))));
        let n = fake.reports.len();
        assert_eq!(fake.reports[n - 2], (&b"alive"[..], &b"error"[..]));
        assert_eq!(fake.reports[n - 1], (&b"halt"[..], &b"ok"[..]));
    }

    #[test]
    fn fault_after_bring_up_is_taken_by_the_service_pass() {
        let (mut fake, mut running, _) = alive(Options::synthetic());
        fake.fault_after(1_000);
        let before = fake.acknowledgements;
        assert_eq!(running.service(&mut fake).unwrap_err(), Error::Fault);
        assert!(fake.acknowledgements > before);
    }

    #[test]
    fn quiet_device_returns_from_the_service_pass_within_one_slice() {
        let (mut fake, mut running, _) = alive(Options::synthetic());
        let before = fake.now_us().unwrap();
        assert!(running.service(&mut fake).is_ok());
        assert!(fake.now_us().unwrap() - before <= ONE_SLICE_US);
    }

    #[test]
    fn bring_up_keeps_the_link_out_of_l0s() {
        let (fake, _, _) = alive(Options::synthetic());
        assert_ne!(fake.register(GIO_REG) & GIO_REG_L0S_DISABLED, 0);
    }

    #[test]
    fn silent_firmware_leaves_the_interrupt_registers_in_the_log() {
        let options = Options {
            never_alive: true,
            ..Options::synthetic()
        };
        let (fake, result, _) = boot_with(options, &synthetic::ucode());
        assert_eq!(result.unwrap_err(), Error::Timeout);
        let names: Vec<&[u8]> = fake.registers.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                &b"int"[..],
                b"fh-int-status",
                b"msix-fh-causes",
                b"msix-hw-causes",
                b"gp-cntrl",
            ]
        );
        assert_eq!(
            fake.registers.last(),
            Some(&(&b"gp-cntrl"[..], GP_INIT_DONE | GP_MAC_CLOCK_READY))
        );
    }

    #[test]
    fn rx_free_index_trigger_waits_for_alive_cause() {
        let (fake, _, _) = alive(Options::synthetic());
        assert_eq!(fake.restocks, [(true, true)]);
    }

    #[test]
    fn scratch_image_tables_are_adjacent_and_the_size_field_counts_the_scratch_dwords() {
        use crate::firmware::ucode::IMAGE_ENTRIES;
        use crate::pcie::context::{SCRATCH_BYTES, Scratch, scratch_at};
        assert_eq!(scratch_at::LMAC, scratch_at::UMAC + IMAGE_ENTRIES * 8);
        assert_eq!(scratch_at::PAGING, scratch_at::LMAC + IMAGE_ENTRIES * 8);
        let encoded = Scratch {
            mac_id: 0,
            free_rbd: 0,
            umac: &[],
            lmac: &[],
            paging: &[],
        }
        .encode();
        let size = u16::from_le_bytes([
            encoded[scratch_at::SIZE_DWORDS],
            encoded[scratch_at::SIZE_DWORDS + 1],
        ]);
        assert_eq!(usize::from(size), SCRATCH_BYTES / 4);
    }
}
