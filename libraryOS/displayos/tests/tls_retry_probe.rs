#[path = "../src/runtime/tasks/tls_retry_probe.rs"]
mod tls_retry_probe;

#[test]
fn a_complete_tls13_retry_must_select_one_advertised_group() {
    // RFC 8446 ServerHello encoding, fixed HRR random and an empty session ID.
    let record = [
        22, 3, 3, 0, 56, 2, 0, 0, 52, 3, 3, 0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe,
        0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e,
        0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c, 0, 0x13, 2, 0, 0, 12, 0, 43, 0, 2, 3, 4, 0,
        51, 0, 2, 2, 2,
    ];
    use tls_retry_probe::{Group, requested_group};
    assert_eq!(requested_group(&record), Some(Group::MlKem1024));
    let mut hybrid = record;
    hybrid[59..].copy_from_slice(&[0x11, 0xec]);
    assert_eq!(requested_group(&hybrid), Some(Group::Hybrid));
    let mut classical = record;
    classical[59..].copy_from_slice(&[0, 0x1d]);
    assert_eq!(requested_group(&classical), None);
    let mut repeated = record.to_vec();
    repeated.extend_from_slice(&record[55..]);
    for index in [4, 8, 48] {
        repeated[index] += 6;
    }
    assert_eq!(requested_group(&repeated), None);
    let mut cookie = record.to_vec();
    cookie.extend_from_slice(&[0, 44, 0, 3, 0, 1, 42]);
    for index in [4, 8, 48] {
        cookie[index] += 7;
    }
    assert_eq!(requested_group(&cookie), Some(Group::MlKem1024));
    cookie[66] = 2;
    assert_eq!(requested_group(&cookie), None);
    for end in 0..record.len() {
        assert_eq!(requested_group(&record[..end]), None);
    }
    for offset in [5, 11, 45, 48, 54, 60] {
        let mut changed = record;
        changed[offset] ^= 1;
        assert_eq!(requested_group(&changed), None);
    }
}

#[test]
fn probe_has_no_secret_or_classical_fallback() {
    use tls_retry_probe::client_hello;
    let host = "localhost";
    let packet = client_hello(host, [27; 32], 512).unwrap();
    assert!(client_hello("", [27; 32], 512).is_none());
    assert!(client_hello(host, [27; 32], packet.len() - 1).is_none());
    assert_eq!(&packet[0..3], &[22, 3, 1]);
    assert_eq!(&packet[11..43], &[27; 32]);
    assert_eq!(
        usize::from(u16::from_be_bytes([packet[3], packet[4]])) + 5,
        packet.len()
    );
    let extensions = [
        0, 10, 0, 6, 0, 4, 0x11, 0xec, 2, 2, 0, 13, 0, 4, 0, 2, 9, 6, 0, 43, 0, 3, 2, 3, 4, 0, 51,
        0, 2, 0, 0,
    ];
    assert!(packet.ends_with(&extensions));
    println!(
        "TLS_PROBE {}",
        packet
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect::<String>()
    );
}
