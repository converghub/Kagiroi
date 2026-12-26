extern crate alloc;

#[path = "../src/storage/byte_range_lock.rs"]
mod byte_range_lock;

#[test]
fn backwards_and_open_ended_ranges_round_trip_without_signed_overflow() {
    use byte_range_lock::{length as flock_length, resolve as flock_range};
    let r = flock_range(100, -10, -20).unwrap();
    assert_eq!((r.start, flock_length(r)), (70, 20));
    assert_eq!(flock_length(flock_range(0, 0, 0).unwrap()), 0);
    assert!(flock_range(0, -1, 2).is_none());
    assert!(flock_range(u64::MAX, 1, 2).is_none());
}

#[test]
fn fcntl_validates_file_access_and_reports_the_conflicting_range_and_owner() {
    use abi::proc_self as wire;
    use byte_range_lock::{File, Table};
    let mut request = [0u8; wire::RANGE_BYTES_V1];
    request[..3].copy_from_slice(&[wire::RANGE_RESERVE_V1, 1, 1]);
    request[8..16].copy_from_slice(&2i64.to_le_bytes());
    request[16..24].copy_from_slice(&3i64.to_le_bytes());
    let file = File::Kernel(19);
    let mut locks = Table::new();
    assert_eq!(
        locks.apply(file, 41, 6, true, false, &mut request),
        Err(-abi::errno::EBADF)
    );
    assert_eq!(
        locks.apply(file, 41, 6, true, true, &mut request),
        Ok(false)
    );
    request[0] = wire::RANGE_QUERY_V1;
    let mut answer = request;
    assert_eq!(locks.apply(file, 42, 6, true, false, &mut answer), Ok(true));
    assert_eq!(&answer[..4], &41u32.to_le_bytes());
    assert_eq!(answer[4], 1);
    assert_eq!(&answer[8..16], &8u64.to_le_bytes());
    assert_eq!(&answer[16..24], &3u64.to_le_bytes());
    locks.close(file, 41);
    assert_eq!(
        locks.apply(file, 42, 6, true, false, &mut request),
        Ok(false)
    );
    request[5] = 1;
    assert_eq!(
        locks.apply(file, 42, 6, true, false, &mut request),
        Err(-abi::errno::EINVAL)
    );
}

#[test]
fn each_lock_ticket_binds_the_exact_command_number_and_argument() {
    use abi::linux_seccomp::{TicketUseV1, ticketed_linux_call_v1};
    assert!(ticketed_linux_call_v1(25));
    let request = TicketUseV1::FileRange {
        fd: 3,
        command: 5,
        address: 0x5678,
    };
    let args = [3, 5, 0x5678, 0, 0, 0];
    assert!(request.matches(25, &args));
    assert!(!request.matches(24, &args));
    for i in 0..3 {
        let mut other = args;
        other[i] += 1;
        assert!(!request.matches(25, &other));
    }
}
