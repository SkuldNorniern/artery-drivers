use super::fake::{Chip, Event};
use super::rig::{container, delay, entry, full_tables, poll, radio, update, write};
use crate::bus::Registers;
use crate::tables::{Channel18, Error, Kind, RunError, Step, Tables, radio_word, run};

#[test]
fn a_complete_container_exposes_each_section_and_decodes_every_step() {
    let bytes = full_tables();
    let tables = Tables::parse(&bytes).unwrap();
    let enable = tables.section(Kind::Enable).unwrap();
    let steps: Vec<_> = enable.steps().collect();
    assert_eq!(
        steps[0],
        Some(Step::Write {
            address: 5,
            width: 1,
            value: 1
        })
    );
    assert_eq!(
        steps[1],
        Some(Step::Poll {
            address: 5,
            width: 1,
            mask: 1,
            expected: 1
        })
    );
    assert!(tables.section(Kind::Disable).is_some());
}

#[test]
fn a_container_with_the_wrong_magic_version_or_length_is_refused_before_use() {
    let good = full_tables();
    let mut magic = good.clone();
    magic[0] = b'X';
    assert_eq!(Tables::parse(&magic), Err(Error::Magic));
    let mut version = good.clone();
    version[4] = 2;
    assert_eq!(Tables::parse(&version), Err(Error::Version));
    assert_eq!(Tables::parse(&good[..5]), Err(Error::Short));
    assert_eq!(Tables::parse(&good[..good.len() - 1]), Err(Error::Section));
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(Tables::parse(&trailing), Err(Error::Section));
}

#[test]
fn a_section_listed_twice_or_with_an_unknown_kind_is_refused() {
    let twice = container(&[(Kind::Mac, vec![]), (Kind::Mac, vec![])]);
    assert_eq!(Tables::parse(&twice), Err(Error::Section));
    let mut unknown = container(&[(Kind::Mac, vec![])]);
    unknown[8] = 99;
    assert_eq!(Tables::parse(&unknown), Err(Error::Section));
}

#[test]
fn an_entry_with_an_unknown_operation_or_width_is_refused_at_parse_time() {
    for bad in [
        entry(9, 1, 0, 0, 0),
        entry(1, 3, 0, 0, 0),
        entry(5, 0, 0x100, 0, 0),
        entry(5, 0, 0x18, 0x10_0000, 0),
    ] {
        assert_eq!(
            Tables::parse(&container(&[(Kind::Mac, vec![bad])])),
            Err(Error::Entry)
        );
    }
}

#[test]
fn steps_run_in_order_through_the_register_protocol() {
    let bytes = container(&[(
        Kind::Mac,
        vec![
            write(0x0100, 2, 0x06FF),
            update(0x0110, 1, 0x0F, 0x30),
            delay(25),
            write(0x0200, 4, 0xAABB_CCDD),
        ],
    )]);
    let tables = Tables::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.registers[0x0110] = 0xFF;
    let mut registers = Registers::new(chip);
    let mut radio = Channel18::default();
    run(
        &mut registers,
        &tables.section(Kind::Mac).unwrap(),
        &mut radio,
        0x0840,
    )
    .unwrap();
    let events = registers.bus.events.clone();
    assert_eq!(
        events,
        [
            Event::Write {
                address: 0x0100,
                bytes: vec![0xFF, 0x06]
            },
            Event::Write {
                address: 0x0110,
                bytes: vec![0xF0]
            },
            Event::Pause(25),
            Event::Write {
                address: 0x0200,
                bytes: vec![0xDD, 0xCC, 0xBB, 0xAA]
            },
        ]
    );
}

#[test]
fn a_poll_that_never_matches_names_the_register_it_gave_up_on() {
    let bytes = container(&[(Kind::Enable, vec![poll(0x0005, 1, 1, 1)])]);
    let tables = Tables::parse(&bytes).unwrap();
    let mut registers = Registers::new(Chip::new());
    let mut radio = Channel18::default();
    assert_eq!(
        run(
            &mut registers,
            &tables.section(Kind::Enable).unwrap(),
            &mut radio,
            0x0840
        ),
        Err(RunError::Timeout { address: 5 })
    );
}

#[test]
fn a_radio_write_is_encoded_for_the_serial_port_and_the_channel_register_is_remembered() {
    let bytes = container(&[(Kind::Radio, vec![radio(0x18, 0x0C01), radio(0x00, 0x30000)])]);
    let tables = Tables::parse(&bytes).unwrap();
    let mut registers = Registers::new(Chip::new());
    let mut remembered = Channel18::default();
    run(
        &mut registers,
        &tables.section(Kind::Radio).unwrap(),
        &mut remembered,
        0x0840,
    )
    .unwrap();
    assert_eq!(remembered.value, Some(0x0C01));
    assert_eq!(
        registers.bus.writes(),
        [
            (0x0840, (0x18u32 << 20 | 0x0C01).to_le_bytes().to_vec()),
            (0x0840, 0x30000u32.to_le_bytes().to_vec()),
        ]
    );
    assert_eq!(radio_word(0x18, 0xFFFF_FFFF), 0x018F_FFFF);
}

#[test]
fn a_bus_failure_in_a_step_stops_the_section() {
    let bytes = container(&[(
        Kind::Mac,
        vec![update(0x0100, 1, 1, 0), write(0x0101, 1, 1)],
    )]);
    let tables = Tables::parse(&bytes).unwrap();
    let mut chip = Chip::new();
    chip.fail_reads = true;
    let mut registers = Registers::new(chip);
    let mut radio = Channel18::default();
    assert_eq!(
        run(
            &mut registers,
            &tables.section(Kind::Mac).unwrap(),
            &mut radio,
            0x0840
        ),
        Err(RunError::Bus)
    );
    assert!(registers.bus.writes().is_empty());
}
