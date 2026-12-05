use super::boot::{self, start};
use super::dma::{Arena, CHUNK_LIMIT, Error as DmaError};
use super::interrupt::Mode;
use super::model::{self, AX210, Model};
use super::regs::{GIO_REG, GIO_REG_L0S_DISABLED, GP_INIT_DONE, GP_MAC_CLOCK_READY};
use super::rx::PACKET_MAX;
use super::{Error, device::Device};
use crate::fake::{Fake, Frame, Options};
use crate::firmware::pnvm::Pnvm;
use crate::firmware::ucode::Ucode;
use crate::synthetic;

const BUDGET: u32 = 16 << 20;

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

#[test]
fn firmware_sections_and_loader_reach_the_device_intact_over_msi() {
    let (fake, running, arena) = alive(Options::synthetic());
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    assert_eq!(fake.verified_sections, 4);
    assert!(fake.verified_loader);
    assert_eq!(running.interrupts.mode, Mode::Msi);
    assert_eq!(running.alive.lmac_major, 77);
    assert_eq!(running.alive.umac_major, 5);
    assert_eq!(running.alive.umac_minor, 6);
    assert_eq!(running.alive.sku, synthetic::SKU);
    assert!(arena.reserved() > CHUNK_LIMIT);
    assert!(arena.reserved() <= BUDGET);
}

#[test]
fn alive_arrives_through_the_interrupt_and_it_is_acknowledged() {
    let (fake, _, _) = alive(Options::synthetic());
    assert!(fake.acknowledgements >= 1);
    assert!(fake.alive_delivered);
}

#[test]
fn msix_routes_every_cause_to_vector_zero_without_auto_clear() {
    let options = Options {
        msix: true,
        ..Options::synthetic()
    };
    let (fake, running, _) = alive(options);
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    assert_eq!(running.interrupts.mode, Mode::MsiX);
    assert_eq!(fake.ivar.len(), 4 + 12 + 1);
    assert!(fake.ivar.values().all(|byte| *byte == 0x80));
}

#[test]
fn a_card_owned_by_firmware_is_taken_through_the_prepare_handshake() {
    let options = Options {
        needs_prepare: true,
        ..Options::synthetic()
    };
    let (fake, running, _) = alive(options);
    assert!(fake.violations.is_empty());
    assert!(fake.resets >= 1);
    assert!(running.alive.flags == 0);
}

#[test]
fn a_device_that_is_not_an_ax210_is_refused_before_any_reset() {
    let options = Options {
        wrong_revision: true,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::WrongDevice(0x340));
    assert_eq!(fake.resets, 0);
}

#[test]
fn a_clock_that_never_stabilises_is_reported() {
    let options = Options {
        clock_stuck: true,
        ..Options::synthetic()
    };
    let (_, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::ClockStuck);
}

#[test]
fn silence_after_the_kick_times_out_after_two_seconds_of_device_time() {
    let options = Options {
        never_alive: true,
        ..Options::synthetic()
    };
    let (mut fake, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Timeout);
    assert!(fake.now_us().unwrap() >= 2_000_000);
}

#[test]
fn a_firmware_that_reports_failure_is_not_treated_as_alive() {
    let options = Options {
        alive_status: 0xdead,
        ..Options::synthetic()
    };
    let (_, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::AliveRefused(0xdead));
}

#[test]
fn without_bus_mastering_the_device_cannot_fetch_and_no_alive_follows() {
    let options = Options {
        bus_master_ignored: true,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Timeout);
    assert!(fake.violations.contains(&"dma read without bus master"));
}

#[test]
fn a_section_larger_than_one_pool_chunk_is_refused_by_name() {
    let big = vec![9u8; CHUNK_LIMIT as usize + 1];
    let bytes = synthetic::container(&[
        synthetic::section(19, 0, &big),
        synthetic::tlv(52, synthetic::LOADER),
    ]);
    let (_, result, _) = boot_with(Options::synthetic(), &bytes);
    assert_eq!(result.unwrap_err(), Error::Dma(DmaError::TooLarge));
}

#[test]
fn the_dma_budget_from_the_manifest_is_enforced() {
    let mut fake = Fake::new(Options::synthetic());
    let mut arena = Arena::new(512 << 10);
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let result = start(&mut fake, &mut arena, &ucode);
    assert_eq!(result.unwrap_err(), Error::Dma(DmaError::Budget));
}

#[test]
fn a_pool_that_refuses_allocation_stops_bring_up() {
    let options = Options {
        allocation_limit: 1,
        ..Options::synthetic()
    };
    let (_, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Dma(DmaError::Refused));
}

#[test]
fn a_span_that_would_cross_four_gibibytes_is_not_handed_out() {
    let mut fake = Fake::new(Options {
        first_base: 0xffff_f000,
        ..Options::synthetic()
    });
    let mut arena = Arena::new(BUDGET);
    assert_eq!(
        arena.alloc(&mut fake, 8192, 4096).unwrap_err(),
        DmaError::CrossesBoundary
    );
}

#[test]
fn many_small_structures_share_chunks_and_big_ones_get_their_own() {
    let (_, _, arena) = alive(Options::synthetic());
    assert!(
        arena.chunks() >= 2 && arena.chunks() <= 8,
        "{}",
        arena.chunks()
    );
}

#[test]
fn continuous_pnvm_is_one_contiguous_copy_of_both_chunks() {
    let options = Options::synthetic();
    let bytes = synthetic::ucode_with(false);
    let (mut fake, result, mut arena) = boot_with(options, &bytes);
    let mut running = result.unwrap();
    assert!(running.needs_pnvm());
    let ucode = Ucode::parse(&bytes).unwrap();
    let image = synthetic::pnvm();
    let pnvm = Pnvm::parse(&image, running.pnvm_target()).unwrap();
    running
        .load_pnvm(&mut fake, &mut arena, &ucode, &pnvm)
        .unwrap();
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    assert_eq!(fake.pnvm.unwrap().len(), 136);
}

#[test]
fn fragmented_pnvm_is_described_by_an_address_table() {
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
    let options = Options::synthetic();
    let bytes = synthetic::ucode_with(false);
    let (mut fake, result, mut arena) = boot_with(options, &bytes);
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
fn the_receive_ring_keeps_flowing_past_the_number_of_posted_buffers() {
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
fn a_firmware_error_interrupt_after_alive_is_reported_as_a_fault() {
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
fn stopping_resets_the_function_and_masks_interrupts() {
    let (mut fake, running, _) = alive(Options::synthetic());
    let before = fake.resets;
    running.stop(&mut fake).unwrap();
    assert_eq!(fake.resets, before + 1);
    assert!(!fake.wait_interrupt(1_000));
}

#[test]
fn an_unreadable_clock_fails_bring_up_instead_of_spinning() {
    let options = Options {
        clock_lost: true,
        ..Options::synthetic()
    };
    let (_, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Clock);
}

const OTHER_CARD: Model = Model {
    vendor: 0x1234,
    device: 0x5678,
    ..AX210
};

#[test]
fn a_card_is_driven_by_the_row_whose_pci_id_it_reports() {
    let mut fake = Fake::new(Options::synthetic());
    assert_eq!(
        model::identify(&mut fake, &[OTHER_CARD, AX210]).unwrap(),
        &AX210
    );
}

#[test]
fn a_pci_id_without_a_row_is_refused_by_its_id() {
    let mut fake = Fake::new(Options::synthetic());
    assert_eq!(
        model::identify(&mut fake, &[OTHER_CARD]).unwrap_err(),
        Error::UnknownDevice(0x2725_8086)
    );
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
fn every_bring_up_step_reports_ok_once_in_order() {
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
fn a_refused_step_is_the_last_line_and_nothing_after_it_is_reported() {
    let options = Options {
        wrong_revision: true,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert!(matches!(result, Err(Error::WrongDevice(_))));
    assert_eq!(
        fake.reports,
        [
            (&b"pci-id"[..], &b"ok"[..]),
            (&b"power"[..], &b"ok"[..]),
            (&b"decode"[..], &b"ok"[..]),
            (&b"hw-rev"[..], &b"hardware revision is not AX210"[..]),
        ]
    );
}

#[test]
fn silence_after_the_kick_is_reported_as_the_alive_step() {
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
fn a_function_still_in_d3_is_refused_before_any_register_is_read() {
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
fn a_function_with_memory_decoding_off_is_refused_at_the_decode_step() {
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
fn a_function_refused_in_d3_comes_up_after_a_function_level_reset() {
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
fn scratch_image_tables_follow_reference_offsets() {
    use super::context::{SCRATCH_BYTES, Scratch, scratch_at};
    use crate::firmware::ucode::IMAGE_ENTRIES;
    assert_eq!(scratch_at::UMAC, 124);
    assert_eq!(scratch_at::LMAC, 124 + IMAGE_ENTRIES * 8);
    assert_eq!(scratch_at::PAGING, 124 + 2 * IMAGE_ENTRIES * 8);
    assert_eq!(SCRATCH_BYTES, 1660);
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
    assert_eq!(size, 415);
}

#[test]
fn msix_unmasks_the_receive_queue_cause_so_receive_completions_interrupt() {
    use super::regs::{MSIX_FH_INT_MASK, MSIX_FH_RX_QUEUE0};
    let options = Options {
        msix: true,
        ..Options::synthetic()
    };
    let (mut fake, _, _) = alive(options);
    assert_eq!(fake.read32(MSIX_FH_INT_MASK) & MSIX_FH_RX_QUEUE0, 0);
}

#[test]
fn a_receive_flood_is_acknowledged_while_the_driver_drains_it() {
    let options = Options {
        never_alive: true,
        flood: 4096,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Timeout);
    assert!(fake.acknowledgements >= 64, "{}", fake.acknowledgements);
}

#[test]
fn a_flood_of_blank_completions_is_acknowledged_while_the_driver_drains_it() {
    let options = Options {
        never_alive: true,
        flood: 4096,
        flood_blank: true,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert_eq!(result.unwrap_err(), Error::Timeout);
    assert!(fake.acknowledgements >= 8, "{}", fake.acknowledgements);
}

#[test]
fn a_failed_bring_up_leaves_the_function_without_bus_mastering() {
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
fn a_card_that_is_not_an_ax210_is_not_reset_on_the_way_out() {
    let options = Options {
        wrong_revision: true,
        ..Options::synthetic()
    };
    let (fake, result, _) = boot_with(options, &synthetic::ucode());
    assert!(matches!(result, Err(Error::WrongDevice(_))));
    assert_eq!(fake.resets, 0);
}

#[test]
fn a_refused_alive_is_reported_as_an_error_outcome_before_the_halt() {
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
fn a_fault_raised_after_bring_up_is_taken_by_the_service_pass() {
    let (mut fake, mut running, _) = alive(Options::synthetic());
    fake.fault_after(1_000);
    let before = fake.acknowledgements;
    assert_eq!(running.service(&mut fake).unwrap_err(), Error::Fault);
    assert!(fake.acknowledgements > before);
}

#[test]
fn a_quiet_device_returns_from_the_service_pass_within_one_slice() {
    let (mut fake, mut running, _) = alive(Options::synthetic());
    let before = fake.now_us().unwrap();
    assert!(running.service(&mut fake).is_ok());
    assert!(fake.now_us().unwrap() - before <= 10_000);
}
