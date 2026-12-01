use super::boot::{self, start};
use super::context::{CONTEXT_BYTES, SCRATCH_BYTES, context_at, scratch_at};
use super::device::Device;
use super::dma::{Arena, PAGE, Span};
use super::plan::{COMPLETION_RINGS, INDEX_BYTES, Plan, TRANSFER_RINGS};
use super::regs::{CTXT_INFO_ADDR, IML_DATA_ADDR, IML_SIZE};
use crate::fake::{Fake, Options};
use crate::firmware::ucode::{IMAGE_ENTRIES, Ucode};
use crate::synthetic;
use std::vec::Vec;

const BUDGET: u32 = 16 << 20;
const ABOVE_4G: u64 = 0x1_2000_0000;

fn booted(options: Options) -> (Fake, boot::Running, Arena) {
    let mut fake = Fake::new(options);
    let mut arena = Arena::new(BUDGET);
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let running = start(&mut fake, &mut arena, &ucode).unwrap();
    (fake, running, arena)
}

fn spans(plan: &Plan) -> [(&'static str, Span); 13] {
    [
        ("context", plan.context),
        ("scratch", plan.scratch),
        ("info", plan.info),
        ("transfer_tail", plan.transfer_tail),
        ("completion_tail", plan.completion_tail),
        ("loader", plan.loader),
        ("cmd_ring", plan.cmd_ring),
        ("cmd_first", plan.cmd_first),
        ("cmd_buffers", plan.cmd_buffers),
        ("rx_ring", plan.rx_ring),
        ("rx_used", plan.rx_used),
        ("rx_status", plan.rx_status),
        ("rx_buffers", plan.rx_buffers),
    ]
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[test]
fn no_two_structures_given_to_the_device_overlap() {
    let (_, running, _) = booted(Options::synthetic());
    let all = spans(&running.plan);
    for (index, (name, span)) in all.iter().enumerate() {
        for (other_name, other) in &all[index + 1..] {
            let disjoint = span.device + u64::from(span.bytes) <= other.device
                || other.device + u64::from(other.bytes) <= span.device;
            assert!(disjoint, "{name} overlaps {other_name}");
        }
    }
}

#[test]
fn rings_and_tables_the_device_masters_start_on_a_page() {
    let (_, running, _) = booted(Options::synthetic());
    let plan = running.plan;
    for (name, span) in [
        ("info", plan.info),
        ("cmd_ring", plan.cmd_ring),
        ("rx_ring", plan.rx_ring),
        ("rx_used", plan.rx_used),
        ("rx_buffers", plan.rx_buffers),
    ] {
        assert_eq!(span.device % u64::from(PAGE), 0, "{name}");
    }
}

#[test]
fn index_arrays_hold_every_ring_the_hardware_can_name_without_touching_a_neighbour() {
    let (_, running, _) = booted(Options::synthetic());
    let plan = running.plan;
    assert!(plan.transfer_tail.bytes >= TRANSFER_RINGS * INDEX_BYTES);
    assert!(plan.completion_tail.bytes >= COMPLETION_RINGS * INDEX_BYTES);
    assert!(plan.rx_status.bytes >= COMPLETION_RINGS * INDEX_BYTES);
}

#[test]
fn context_info_names_exactly_the_spans_that_were_allocated() {
    let (mut fake, running, _) = booted(Options::synthetic());
    let plan = running.plan;
    let mut context = [0u8; CONTEXT_BYTES];
    plan.context.read(&mut fake, 0, &mut context);
    let expected = [
        (context_at::PRPH_INFO, plan.info),
        (context_at::COMPLETION_HEAD, plan.rx_status),
        (context_at::TRANSFER_TAIL, plan.transfer_tail),
        (context_at::COMPLETION_TAIL, plan.completion_tail),
        (context_at::TRANSFER_BASE, plan.cmd_ring),
        (context_at::COMPLETION_BASE, plan.rx_used),
        (context_at::SCRATCH_BASE, plan.scratch),
    ];
    for (at, span) in expected {
        assert_eq!(le64(&context, at), span.device, "field at {at}");
    }
    let mut scratch = [0u8; SCRATCH_BYTES];
    plan.scratch.read(&mut fake, 0, &mut scratch);
    assert_eq!(le64(&scratch, scratch_at::FREE_RBD), plan.rx_ring.device);
}

#[test]
fn a_pool_above_four_gibibytes_reaches_the_device_with_both_address_halves() {
    let options = Options {
        first_base: ABOVE_4G,
        ..Options::synthetic()
    };
    let (mut fake, running, _) = booted(options);
    let plan = running.plan;
    assert!(plan.context.device >= ABOVE_4G);
    let register = |fake: &mut Fake, low: u32| {
        u64::from(fake.read32(low)) | u64::from(fake.read32(low + 4)) << 32
    };
    assert_eq!(register(&mut fake, CTXT_INFO_ADDR), plan.context.device);
    assert_eq!(register(&mut fake, IML_DATA_ADDR), plan.loader.device);
    assert_eq!(fake.read32(IML_SIZE), plan.loader.bytes);
    let mut context = [0u8; CONTEXT_BYTES];
    plan.context.read(&mut fake, 0, &mut context);
    assert_eq!(
        le64(&context, context_at::TRANSFER_TAIL),
        plan.transfer_tail.device
    );
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
}

#[test]
fn every_section_buffer_holds_its_whole_section_and_starts_on_a_page() {
    let (mut fake, running, _) = booted(Options::synthetic());
    let plan = running.plan;
    let mut scratch = [0u8; SCRATCH_BYTES];
    plan.scratch.read(&mut fake, 0, &mut scratch);
    let mut placed = Vec::new();
    for table in [scratch_at::LMAC, scratch_at::UMAC, scratch_at::PAGING] {
        for index in 0..IMAGE_ENTRIES {
            let entry = le64(&scratch, table + index * 8);
            if entry == 0 {
                break;
            }
            assert_eq!(entry % u64::from(PAGE), 0);
            placed.push(entry);
        }
    }
    let wanted = synthetic::expected_sections();
    assert_eq!(placed.len(), wanted.len());
    for (entry, section) in placed.iter().zip(&wanted) {
        let mut copy = vec![0u8; section.len()];
        assert!(fake.device_read_into(*entry, &mut copy));
        assert_eq!(&copy, section);
    }
}

#[test]
#[should_panic(expected = "write past the end of a span")]
fn a_span_never_writes_past_its_own_end() {
    let mut fake = Fake::new(Options::synthetic());
    let mut arena = Arena::new(BUDGET);
    let span = arena.alloc(&mut fake, 64, 64).unwrap();
    span.write(&mut fake, 60, &[0u8; 8]);
}
