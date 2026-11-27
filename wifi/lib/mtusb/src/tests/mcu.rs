use super::fake::{COMMAND, Event, RESPONSE, Scripted};
use crate::mcu::{Endpoints, Error, Mcu, PAYLOAD_MAX};

fn mcu() -> Mcu {
    Mcu::new(Endpoints {
        command: COMMAND,
        response: RESPONSE,
    })
}

fn answer(usb: &mut Scripted, sequence: u8, kind: u32) {
    usb.responses.push_back(
        ((u32::from(sequence) << 16) | (kind << 20))
            .to_le_bytes()
            .to_vec(),
    );
}

#[test]
fn an_answered_command_returns_when_its_own_sequence_is_done() {
    let mut usb = Scripted::default();
    let mut mcu = mcu();
    mcu.send(&mut usb, 31, &[0; 8], true).unwrap();
    assert_eq!(usb.commands(31).len(), 1);
    assert!(usb.responses.is_empty());
}

#[test]
fn an_unanswered_command_does_not_wait_and_carries_sequence_zero() {
    let mut usb = Scripted::default();
    let mut mcu = mcu();
    usb.silent_mcu = true;
    mcu.send(&mut usb, 1, &[0; 8], false).unwrap();
    assert_eq!(usb.slept_us, 0);
    assert_eq!(usb.commands(1).len(), 1);
}

#[test]
fn the_sequence_counter_never_hands_out_zero_to_an_answered_command() {
    let mut usb = Scripted::default();
    let mut mcu = mcu();
    for _ in 0..40 {
        mcu.send(&mut usb, 12, &[0; 8], true).unwrap();
    }
    assert_eq!(usb.commands(12).len(), 40);
}

#[test]
fn a_silent_firmware_fails_the_command_after_bounded_retries() {
    let mut usb = Scripted {
        silent_mcu: true,
        ..Scripted::default()
    };
    let mut mcu = mcu();
    assert_eq!(
        mcu.send(&mut usb, 31, &[0; 8], true),
        Err(Error::NoResponse)
    );
    assert_eq!(usb.slept_us, 5 * 300 * 1000);
}

#[test]
fn an_event_for_another_sequence_is_skipped_until_the_matching_one_arrives() {
    let mut usb = Scripted {
        silent_mcu: true,
        ..Scripted::default()
    };
    answer(&mut usb, 9, 0);
    answer(&mut usb, 1, 1);
    answer(&mut usb, 1, 0);
    let mut mcu = mcu();
    assert_eq!(mcu.send(&mut usb, 31, &[0; 8], true), Ok(()));
}

#[test]
fn a_payload_longer_than_one_command_is_refused_before_anything_is_sent() {
    let mut usb = Scripted::default();
    let mut mcu = mcu();
    let long = [0u8; PAYLOAD_MAX + 4];
    assert_eq!(mcu.send(&mut usb, 12, &long, false), Err(Error::TooLong));
    assert!(
        usb.events
            .iter()
            .all(|event| !matches!(event, Event::Command(..)))
    );
}
