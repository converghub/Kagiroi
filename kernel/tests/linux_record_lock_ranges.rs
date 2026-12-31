extern crate alloc;

#[path = "../src/storage/byte_range_lock.rs"]
mod byte_range_lock;

#[path = "fixtures/source_order.rs"]
mod source_order;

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

#[test]
fn stream_ranges_are_owned_by_group_and_object_not_by_descriptor_or_endpoint() {
    use abi::proc_self as wire;
    use byte_range_lock::{File, Table};

    let file = File::Channel(19);
    let alias = File::Channel(19);
    let other = File::Channel(20);
    let boot = File::Kernel(19);
    let owner = 0x10031;
    let peer = 0x20031;
    let mut locks = Table::new();
    let mut write = [0; wire::RANGE_BYTES_V1];
    write[..3].copy_from_slice(&[wire::RANGE_RESERVE_V1, 0, 1]);
    write[8..16].copy_from_slice(&5i64.to_le_bytes());
    write[16..24].copy_from_slice(&2i64.to_le_bytes());
    let mut read = write;
    read[2] = 0;
    assert_eq!(
        locks.apply(alias, owner, 0, true, false, &mut write),
        Err(-abi::errno::EBADF)
    );
    assert_eq!(
        locks.apply(file, owner, 0, false, true, &mut read),
        Err(-abi::errno::EBADF)
    );
    assert_eq!(
        locks.apply(file, owner, 0, false, true, &mut write),
        Ok(false)
    );
    let mut query = read;
    query[0] = wire::RANGE_QUERY_V1;
    assert_eq!(
        locks.apply(alias, owner, 0, true, false, &mut query),
        Ok(false)
    );
    for base in 0..=2 {
        let mut reply = query;
        reply[1] = base;
        assert_eq!(
            locks.apply(alias, peer, 0, true, false, &mut reply),
            Ok(true)
        );
        assert_eq!(&reply[..4], &owner.to_le_bytes());
        assert_eq!(reply[4], 1);
        assert_eq!(&reply[8..24], &write[8..24]);
    }
    assert_eq!(
        locks.apply(alias, peer, 0, true, false, &mut read),
        Err(-abi::errno::EAGAIN)
    );
    let mut adjacent = read;
    adjacent[8..16].copy_from_slice(&7i64.to_le_bytes());
    assert_eq!(
        locks.apply(alias, peer, 0, true, false, &mut adjacent),
        Ok(false)
    );
    for distinct in [other, boot] {
        assert_eq!(
            locks.apply(distinct, peer, 0, true, false, &mut read),
            Ok(false)
        );
    }
    locks.close(alias, owner);
    assert_eq!(
        locks.apply(file, peer, 0, true, false, &mut query),
        Ok(false)
    );
    // A partial release through an alias can leave the adjacent lock intact.
    assert_eq!(
        locks.apply(alias, peer, 0, false, true, &mut write),
        Ok(false)
    );
    let mut release = read;
    release[0] = wire::RANGE_RELEASE_V1;
    assert_eq!(
        locks.apply(file, peer, 0, false, false, &mut release),
        Ok(false)
    );
    assert_eq!(
        locks.apply(alias, owner, 0, false, true, &mut write),
        Ok(false)
    );
    adjacent[2] = 1;
    assert_eq!(
        locks.apply(file, owner, 0, false, true, &mut adjacent),
        Err(-abi::errno::EAGAIN)
    );
    for distinct in [other, boot] {
        assert_eq!(
            locks.apply(distinct, owner, 0, false, true, &mut write),
            Err(-abi::errno::EAGAIN)
        );
    }
    locks.exit(peer);
    assert_eq!(
        locks.apply(file, owner, 0, false, true, &mut adjacent),
        Ok(false)
    );
}

#[test]
fn a_range_uses_the_retained_object_until_close_replacement_or_final_group_exit() {
    use source_order::in_order;
    let descriptors = "proc/resident_descriptors.rs";
    in_order(
        descriptors,
        "fn range_binding(",
        &[
            "FdKind::Channel { channel, end }",
            ".byte_stream(*end)",
            "(File::Channel(id), 0, read, write)",
        ],
    );
    in_order(
        descriptors,
        "pub(crate) fn claim_range(",
        &[
            "fds.get(number)",
            "range_binding(entry, raw[1])",
            ".apply(key, self.leader(pid), base, read, write, raw)",
        ],
    );
    in_order(
        descriptors,
        "pub(crate) fn release_file_locks(",
        &[
            "range_binding(entry, 0)",
            "FILE_LOCKS.lock().close(key, owner)",
        ],
    );
    in_order(
        descriptors,
        "fn retire_one(",
        &["release_file_locks(owner, detached.entry())"],
    );
    in_order(
        descriptors,
        "pub(crate) fn close_if(",
        &[".take_if(", "retire_one(owner, detached)"],
    );
    in_order(
        descriptors,
        "pub(crate) fn replace_with_copy(",
        &[
            ".copy_onto(",
            "retire_one(owner, DetachedFdEntryV1::new(entry))",
        ],
    );
    in_order(
        descriptors,
        "pub(crate) fn close_range(",
        &[
            "fds.remove_range(",
            "drop(fds)",
            "release_file_locks(owner, detached.entry())",
        ],
    );
    in_order(
        descriptors,
        "pub(crate) fn commit(&mut self, fds:",
        &[
            "table.detach_prepared(",
            "drop(table)",
            "for entry in &self.detached",
            "release_file_locks(owner, entry)",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn commit_after_selector<T>(",
        &[
            "state.leader(self.pid)",
            "self.files.commit(&state.fds, leader)",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn detach_released(",
        &[
            "let (tgid, remain) = unregister(pid)",
            "if remain == 0",
            "FILE_LOCKS.lock().exit(tgid)",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn file_range(",
        &[
            "state.claim_range(",
            "if conflict {",
            "if domain != 0",
            "member.group_numbers(owner).visible(domain)",
            "raw[..4].copy_from_slice(&visible.to_le_bytes())",
            "io_copy::write_current(",
        ],
    );
}
