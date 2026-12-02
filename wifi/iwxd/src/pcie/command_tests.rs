use super::Error;
use super::boot::start;
use super::command::{Command, Host};
use super::dma::Arena;
use super::model::AX210;
use super::rx::PACKET_MAX;
use crate::fake::{Fake, Frame, Options};
use crate::firmware::ucode::Ucode;
use crate::synthetic;

const ECHO: u8 = 0x03;
const TIMEOUT_US: u32 = 100_000;

fn host(options: Options) -> (Fake, Host) {
    let mut fake = Fake::new(options);
    let mut arena = Arena::new(16 << 20);
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let running = start(&mut fake, &mut arena, &ucode).unwrap();
    (fake, Host::new(running))
}

fn echo(payload: &[u8]) -> Command<'_> {
    Command {
        group: 0,
        opcode: ECHO,
        version: 2,
        payload,
    }
}

fn ignore(_: &super::command::Incoming, _: &[u8]) {}

#[test]
fn an_echo_returns_its_payload_and_the_device_saw_the_header_fields() {
    let (mut fake, mut host) = host(Options::synthetic());
    let mut out = [0u8; PACKET_MAX];
    let payload: Vec<u8> = (0..30).collect();
    let packet = host
        .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
        .unwrap();
    assert_eq!(&out[..packet.bytes], payload.as_slice());
    let seen = &fake.received[0];
    assert_eq!((seen.command, seen.group, seen.version), (ECHO, 0, 2));
    assert_eq!(seen.payload, payload);
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    assert_eq!(host.in_flight(), 0);
}

#[test]
fn a_command_that_fits_in_the_first_buffer_uses_one_block() {
    let (mut fake, mut host) = host(Options::synthetic());
    let mut out = [0u8; PACKET_MAX];
    let packet = host
        .call(&mut fake, &echo(&[7, 8, 9]), TIMEOUT_US, &mut out, ignore)
        .unwrap();
    assert_eq!(&out[..packet.bytes], &[7, 8, 9]);
    assert!(fake.violations.is_empty());
}

#[test]
fn the_largest_payload_is_accepted_and_one_byte_more_is_refused() {
    let (mut fake, mut host) = host(Options::synthetic());
    let big = vec![0x42u8; host.payload_max() + 1];
    assert_eq!(
        host.send(&mut fake, &echo(&big)).unwrap_err(),
        Error::TooLarge
    );
    let exact = vec![0x42u8; host.payload_max()];
    assert!(host.send(&mut fake, &echo(&exact)).is_ok());
}

#[test]
fn responses_are_matched_to_commands_by_sequence() {
    let (mut fake, mut host) = host(Options::synthetic());
    let tickets: Vec<_> = (0..5u8)
        .map(|index| host.send(&mut fake, &echo(&[index; 3])).unwrap())
        .collect();
    assert_eq!(host.in_flight(), 5);
    let mut out = [0u8; PACKET_MAX];
    for (index, ticket) in tickets.iter().enumerate() {
        let incoming = loop {
            if let Some(incoming) = host.poll(&mut fake, &mut out).unwrap() {
                break incoming;
            }
            fake.wait_for_event();
        };
        assert_eq!(incoming.ticket, Some(*ticket));
        assert_eq!(&out[..3], &[index as u8; 3]);
    }
    assert_eq!(host.in_flight(), 0);
}

#[test]
fn the_ring_wraps_many_times_without_losing_a_command() {
    let (mut fake, mut host) = host(Options::synthetic());
    let mut out = [0u8; PACKET_MAX];
    for round in 0..(AX210.cmd_entries * 3 + 5) {
        let payload = round.to_le_bytes();
        let packet = host
            .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
            .unwrap();
        assert_eq!(&out[..packet.bytes], &payload);
    }
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    assert_eq!(fake.received.len() as u32, AX210.cmd_entries * 3 + 5);
}

#[test]
fn a_full_command_queue_refuses_instead_of_overwriting() {
    let options = Options {
        silent_commands: true,
        ..Options::synthetic()
    };
    let (mut fake, mut host) = host(options);
    for _ in 0..AX210.cmd_entries - 1 {
        host.send(&mut fake, &echo(&[1])).unwrap();
    }
    assert_eq!(
        host.send(&mut fake, &echo(&[1])).unwrap_err(),
        Error::QueueFull
    );
}

#[test]
fn a_silent_device_times_out_and_the_slot_stays_occupied() {
    let options = Options {
        silent_commands: true,
        ..Options::synthetic()
    };
    let (mut fake, mut host) = host(options);
    let mut out = [0u8; PACKET_MAX];
    let result = host.call(&mut fake, &echo(&[1]), 50_000, &mut out, ignore);
    assert_eq!(result.unwrap_err(), Error::Timeout);
    assert_eq!(host.in_flight(), 1);
}

#[test]
fn a_notification_before_the_response_goes_to_the_handler() {
    let options = Options {
        notify_before_response: Some(Frame {
            group: 5,
            command: 0x22,
            sequence: 0x8000,
            payload: vec![9, 9],
        }),
        ..Options::synthetic()
    };
    let (mut fake, mut host) = host(options);
    let mut out = [0u8; PACKET_MAX];
    let mut seen = Vec::new();
    let packet = host
        .call(
            &mut fake,
            &echo(&[4]),
            TIMEOUT_US,
            &mut out,
            |incoming, data| {
                seen.push((
                    incoming.packet.group,
                    incoming.packet.command,
                    data.to_vec(),
                ));
            },
        )
        .unwrap();
    assert_eq!(&out[..packet.bytes], &[4]);
    assert_eq!(seen, vec![(5, 0x22, vec![9, 9])]);
}

#[test]
fn a_response_for_a_command_never_sent_is_a_mismatch() {
    let (mut fake, mut host) = host(Options::synthetic());
    fake.push_notification(Frame {
        group: 0,
        command: ECHO,
        sequence: 5,
        payload: vec![],
    });
    let mut out = [0u8; PACKET_MAX];
    let result = host.call(&mut fake, &echo(&[1]), TIMEOUT_US, &mut out, ignore);
    assert_eq!(result.unwrap_err(), Error::Mismatch(5));
}

#[test]
fn a_command_past_the_first_buffer_travels_in_a_second_block_and_returns_whole() {
    let (mut fake, mut host) = host(Options::synthetic());
    let mut out = [0u8; PACKET_MAX];
    let payload: Vec<u8> = (0..1940u32).map(|at| at as u8).collect();
    let packet = host
        .call(&mut fake, &echo(&payload), TIMEOUT_US, &mut out, ignore)
        .unwrap();
    assert_eq!(&out[..packet.bytes], payload.as_slice());
    assert_eq!(fake.received[0].payload, payload);
    assert!(fake.violations.is_empty(), "{:?}", fake.violations);
}

#[test]
fn only_one_oversized_command_is_in_flight_and_the_next_waits_for_its_reply() {
    let options = Options {
        silent_commands: true,
        ..Options::synthetic()
    };
    let (mut fake, mut host) = host(options);
    let big = vec![3u8; 1000];
    host.send(&mut fake, &echo(&big)).unwrap();
    assert_eq!(
        host.send(&mut fake, &echo(&big)).unwrap_err(),
        Error::QueueFull
    );
    assert!(host.send(&mut fake, &echo(&[1])).is_ok());
}

#[test]
fn a_reply_on_another_queue_is_reported_with_its_queue_and_index_and_matches_no_command() {
    let (mut fake, mut host) = host(Options::synthetic());
    fake.push_notification(Frame {
        group: 0,
        command: 0x1c,
        sequence: (1 << 8) | 5,
        payload: vec![0; 8],
    });
    let mut out = [0u8; PACKET_MAX];
    let incoming = loop {
        if let Some(incoming) = host.poll(&mut fake, &mut out).unwrap() {
            break incoming;
        }
        fake.wait_for_event();
    };
    assert_eq!(
        (incoming.ticket, incoming.queue, incoming.index),
        (None, 1, 5)
    );
}

#[test]
fn the_failed_bit_of_a_reply_is_cleared_from_its_group_and_reported() {
    let (mut fake, mut host) = host(Options::synthetic());
    fake.push_notification(Frame {
        group: 0x40 | 5,
        command: 0x22,
        sequence: 0x8000,
        payload: vec![],
    });
    let mut out = [0u8; PACKET_MAX];
    let incoming = loop {
        if let Some(incoming) = host.poll(&mut fake, &mut out).unwrap() {
            break incoming;
        }
        fake.wait_for_event();
    };
    assert_eq!((incoming.packet.group, incoming.packet.failed), (5, true));
}
