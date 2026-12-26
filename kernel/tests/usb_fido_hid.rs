#[allow(dead_code)]
#[path = "../src/arch/aarch64/fido_hid.rs"]
mod reports;

const REPORT: &[u8] = &[
    0x06, 0xd0, 0xf1, 9, 1, 0xa1, 1, 9, 0x20, 0x15, 0, 0x26, 255, 0, 0x75, 8, 0x95, 64, 0x81, 2, 9,
    0x21, 0x95, 64, 0x91, 2, 0xc0,
];

#[test]
fn fido_collection_requires_both_unnumbered_64_byte_reports() {
    assert!(abi::fido_hid::is_ctap_report(REPORT));
    for (pos, byte) in [
        (1, 1),
        (4, 2),
        (8, 0x21),
        (17, 63),
        (20, 0x20),
        (24, 0xb1),
        (26, 0),
    ] {
        let mut b = REPORT.to_vec();
        b[pos] = byte;
        assert!(!abi::fido_hid::is_ctap_report(&b));
    }
    assert!(!abi::fido_hid::is_ctap_report(
        &[REPORT, &[0xa1, 1, 0xc0]].concat()
    ));
}

#[test]
fn control_envelope_rejects_invalid_or_mismatched_device_metadata() {
    use abi::fido_hid::*;
    let mut hello = std::vec![
        0x50,
        0x10,
        6,
        4,
        1,
        0,
        0xd0,
        0xf1,
        1,
        0,
        64,
        64,
        REPORT.len() as u8,
        0
    ];
    hello.extend_from_slice(REPORT);
    let h = Header {
        kind: HELLO,
        length: hello.len(),
        generation: 5,
        seq: 0,
    };
    let mut bytes = [0; HEADER_BYTES];
    h.encode(&mut bytes);
    assert_eq!(Header::parse(&bytes), Some(h));
    assert_eq!(
        FidoDeviceInfo::from_hello(h, &hello).unwrap().vendor,
        0x1050
    );
    hello[10] = 32;
    assert!(FidoDeviceInfo::from_hello(h, &hello).is_none());
    bytes[12] = 1;
    assert!(Header::parse(&bytes).is_none());
}

#[test]
fn zero_generation_only_names_guest_port_readiness() {
    use abi::fido_hid::*;
    let mut b = [0; HEADER_BYTES];
    Header {
        kind: PORT_READY,
        length: 0,
        generation: 0,
        seq: 0,
    }
    .encode(&mut b);
    assert!(Header::parse(&b).is_some());
    b[5] = REMOVE;
    assert!(Header::parse(&b).is_none());
    b[5] = PORT_READY;
    b[16] = 1;
    assert!(Header::parse(&b).is_none());
}

#[test]
fn only_the_original_generation_and_sequence_complete_a_write() {
    let mut pending = reports::PendingReport::new(13, 7);
    assert!(pending.acknowledge(14, 7, 0).is_err());
    assert!(pending.acknowledge(13, 8, 0).is_err());
    assert_eq!(pending.result(), None);
    assert!(pending.acknowledge(13, 7, 0).is_ok());
    assert!(pending.acknowledge(13, 7, -5).is_err());
    pending.remove();
    assert_eq!(pending.result(), Some(0));
}

#[test]
fn unplug_completes_an_unanswered_write_but_keeps_a_recorded_device_error() {
    let mut pending = reports::PendingReport::new(13, 7);
    pending.remove();
    assert!(pending.acknowledge(13, 7, 0).is_err());
    assert_eq!(pending.result(), Some(-(abi::errno::ENODEV as i32)));

    let mut failed = reports::PendingReport::new(14, 1);
    failed.acknowledge(14, 1, -5).unwrap();
    failed.remove();
    assert_eq!(failed.result(), Some(-5));
}
