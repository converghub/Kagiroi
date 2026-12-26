use super::*;

fn ins(code: u16, yes: u8, no: u8, arg: u32) -> [u8; 8] {
    let mut b = [0; 8];
    b[..2].copy_from_slice(&code.to_le_bytes());
    b[2] = yes;
    b[3] = no;
    b[4..].copy_from_slice(&arg.to_le_bytes());
    b
}

#[test]
fn a_monitor_is_a_nonblocking_raw_or_datagram_socket_of_the_udev_group_only() {
    assert_eq!(socket_type(3 | O_NONBLOCK | O_CLOEXEC), Ok(()));
    assert_eq!(socket_type(2 | O_NONBLOCK), Ok(()));
    assert_eq!(socket_type(3), Err(-EOPNOTSUPP));
    assert_eq!(socket_type(1 | O_NONBLOCK), Err(-EPROTONOSUPPORT));
    assert_eq!(socket_type(3 | O_NONBLOCK | 0o100), Err(-EPROTONOSUPPORT));
    let a = address(0x1234, UDEV_GROUP);
    assert_eq!(bind_address(&a), Ok((0x1234, UDEV_GROUP)));
    assert_eq!(bind_address(&address(0, 0)), Ok((0, 0)));
    assert_eq!(bind_address(&address(0, 1)), Err(-EOPNOTSUPP));
    assert_eq!(bind_address(&a[..11]), Err(-EINVAL));
    let mut other = a;
    other[0] = 1;
    assert_eq!(bind_address(&other), Err(-EINVAL));
    assert_eq!(receive_buffer(1), 2304);
    assert_eq!(receive_buffer(20_000), 40_000);
    assert_eq!(receive_buffer(i32::MAX), MAX_BUFFER);
}

#[test]
fn libudev_classic_filter_matches_network_order_hash_and_validates_paths() {
    let program = [
        ins(0x20, 0, 0, 8),
        ins(0x15, 1, 0, 0xfeedcafe),
        ins(6, 0, 0, u32::MAX),
        ins(0x20, 0, 0, 24),
        ins(0x15, 0, 1, 0xc2caf397),
        ins(6, 0, 0, u32::MAX),
        ins(6, 0, 0, 0),
        ins(6, 0, 0, u32::MAX),
    ]
    .concat();
    let mut f = Filter::empty();
    assert!(!f.attached());
    assert!(f.attach(&program));
    let mut packet = vec![0; 40];
    packet[8..12].copy_from_slice(&0xfeedcafeu32.to_be_bytes());
    assert_eq!(f.length(&packet), 0);
    packet[24..28].copy_from_slice(&0xc2caf397u32.to_be_bytes());
    assert_eq!(f.length(&packet), 40);
    assert_eq!(f.length(&packet[..9]), 0);
    // A jump past the end, a trailing load, an unknown instruction and an
    // oversized program are refused, and the attached filter stays.
    for bad in [
        [ins(0x15, 3, 0, 1), ins(6, 0, 0, 1)].concat(),
        ins(0x20, 0, 0, 0).to_vec(),
        [ins(0x30, 0, 0, 0), ins(6, 0, 0, 1)].concat(),
        vec![0; 8 * (MAX_FILTER_OPS + 1)],
        Vec::new(),
    ] {
        assert!(!f.attach(&bad));
        assert_eq!(f.length(&packet), 40);
    }
    assert!(f.attach(&ins(6, 0, 0, 7)));
    assert_eq!(f.length(&packet), 7);
    f.detach();
    assert_eq!(f.length(&packet), 40);
}

#[test]
fn a_change_is_the_libudev_packet_the_kernel_built_before() {
    let e = EventRecordV1 {
        seq: 3,
        generation: 0x2a,
        vendor: 0x1050,
        product: 0x0407,
        port: 1,
        interface: 0,
        added: true,
    };
    let mut out = [0u8; MAX_PACKET];
    let len = packet(&e, &mut out).unwrap();
    let path = abi::linux_fido_sysfs::DevPath {
        port: 1,
        interface: 0,
        vendor: 0x1050,
        product: 0x0407,
        generation: 0x2a,
    };
    let props = format!(
        "ACTION=add\0DEVPATH={path}\0SUBSYSTEM=hidraw\0SEQNUM=3\0DEVNAME=/dev/hidraw0\0MAJOR={}\0MINOR={}\0",
        abi::linux_fido_sysfs::HIDRAW_MAJOR,
        abi::linux_fido_sysfs::HIDRAW_MINOR
    );
    assert_eq!(&out[40..len], props.as_bytes());
    assert_eq!(&out[..8], b"libudev\0");
    assert_eq!(out[8..12], 0xfeedcafeu32.to_be_bytes());
    assert_eq!(out[20..24], (props.len() as u32).to_ne_bytes());
    assert_eq!(out[24..28], 0xc2caf397u32.to_be_bytes());
    let removed = EventRecordV1 { added: false, ..e };
    let len = packet(&removed, &mut out).unwrap();
    assert!(out[40..len].starts_with(b"ACTION=remove\0"));
    assert_eq!(packet(&e, &mut [0u8; 60]), None);
    let c = credentials();
    assert_eq!(c[..8], 28u64.to_ne_bytes());
    assert_eq!(c[12..16], 2u32.to_ne_bytes());
    assert_eq!(c[16..], [0; 16]);
}
