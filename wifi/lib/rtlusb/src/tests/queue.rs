use crate::queue::{DESCRIPTOR_MAX, Queue, UNITS};

const DESCRIPTOR: [u8; 32] = [0xA5; 32];

#[test]
fn units_leave_the_queue_in_order_one_at_a_time_and_the_queue_refuses_when_full() {
    let mut queue = Queue::new();
    for index in 0..UNITS {
        assert!(queue.push(&DESCRIPTOR, (2, 512), &[index as u8; 30]));
    }
    assert!(!queue.push(&DESCRIPTOR, (2, 512), &[0; 30]));
    for index in 0..UNITS {
        let (endpoint, bytes) = queue.start().unwrap();
        assert_eq!(endpoint, 2);
        assert_eq!(bytes[..32], DESCRIPTOR);
        assert_eq!(bytes[32], index as u8);
        assert!(queue.start().is_none());
        queue.finish();
    }
    assert!(queue.start().is_none());
}

#[test]
fn a_unit_that_would_end_on_a_packet_boundary_carries_one_extra_byte() {
    let mut queue = Queue::new();
    let frame = vec![7u8; 512 - 32];
    assert!(queue.push(&DESCRIPTOR, (3, 512), &frame));
    let (endpoint, bytes) = queue.start().unwrap();
    assert_eq!(endpoint, 3);
    assert_eq!(bytes.len(), 513);
    queue.finish();
    assert!(queue.push(&DESCRIPTOR, (3, 512), &frame[..frame.len() - 1]));
    assert_eq!(queue.start().unwrap().1.len(), 511);
}

#[test]
fn a_frame_longer_than_the_largest_802_11_frame_or_a_descriptor_beyond_the_limit_is_refused() {
    let mut queue = Queue::new();
    assert!(!queue.push(&DESCRIPTOR, (2, 512), &[0; 2353]));
    assert!(!queue.push(&[0; DESCRIPTOR_MAX + 1], (2, 512), &[0; 10]));
    assert!(queue.push(&[0; DESCRIPTOR_MAX], (2, 512), &[0; 2352]));
}
