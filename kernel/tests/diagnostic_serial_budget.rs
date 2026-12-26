extern crate alloc;

#[path = "../src/log/diagnostic_budget.rs"]
mod diagnostic_serial_budget;
#[path = "../src/memory/io_copy.rs"]
mod io_copy;

use diagnostic_serial_budget::SerialOutputBudget;

#[test]
fn lazy_map_packets_keep_prefix_and_powers() {
    let budget = SerialOutputBudget::new();
    let mut emitted = Vec::new();
    for ordinal in 1..=4096 {
        if budget.admit() {
            emitted.push(ordinal);
        }
    }
    assert_eq!(
        emitted,
        [
            1, 2, 3, 4, 5, 6, 7, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096
        ]
    );
    for _ in 0..64 {
        assert!(!budget.admit());
    }
}

#[test]
fn a_nonblocking_read_with_queued_bytes_waits_out_a_refused_copy_admission() {
    // A joined thread can still be finishing its exit and keep the address
    // space's user-access gate closed for a moment. The pipe still holds the
    // byte: read(2) must deliver it, not answer EAGAIN (epoll_drain_diag2.py).
    use io_copy::{IoCopyAdmissionIdentity, IoCopyError, retry_unavailable_copy};
    use std::collections::VecDeque;
    let identity = IoCopyAdmissionIdentity {
        full_pid: 4104,
        root: 0x4000_0000,
        incarnation: 3,
        revision: 7,
    };
    // The first `refusals` attempts are refused before the destination is
    // prepared; every admission wait answers `wait`.
    let run = |refusals: usize, wait: Result<(), ()>| {
        let mut queue = VecDeque::from([b'y']);
        let (mut attempts, mut waits, mut out) = (0usize, Vec::new(), Vec::new());
        let result = retry_unavailable_copy(
            8,
            || {
                attempts += 1;
                if attempts <= refusals {
                    return Err(IoCopyError::Unavailable(identity));
                }
                // The copy of what is queued, taken once it went out.
                let n = queue.len();
                out.extend(queue.drain(..));
                Ok(n as isize)
            },
            |id| {
                waits.push(id);
                wait
            },
        );
        (result, queue, attempts, waits, out)
    };

    // The guest case: one refusal, then the byte.
    let (result, queue, attempts, waits, out) = run(1, Ok(()));
    assert_eq!(result, Ok(1));
    assert!(queue.is_empty());
    assert_eq!((attempts, waits, out), (2, vec![identity], b"y".to_vec()));

    // A refused wait means the address space moved on: the next attempt
    // takes a fresh admission instead of reporting the stale refusal.
    let (result, queue, attempts, _, out) = run(2, Err(()));
    assert_eq!(result, Ok(1));
    assert!(queue.is_empty());
    assert_eq!((attempts, out), (3, b"y".to_vec()));

    // Past the bound the answer is the refusal's EAGAIN and the byte is
    // still queued for the next read.
    let (result, queue, attempts, waits, out) = run(usize::MAX, Ok(()));
    assert_eq!(result.map_err(IoCopyError::errno), Err(-abi::errno::EAGAIN));
    assert_eq!(queue, VecDeque::from([b'y']));
    assert_eq!((attempts, waits.len()), (9, 8));
    assert!(out.is_empty());

    // An actual result is never repeated: neither a fault nor a refusal
    // without an identity to wait for.
    for error in [
        IoCopyError::Errno(-abi::errno::EFAULT),
        IoCopyError::AddressScopeUnavailable,
    ] {
        let (mut attempts, mut waits) = (0, 0);
        let result = retry_unavailable_copy::<isize>(
            8,
            || {
                attempts += 1;
                Err(error)
            },
            |_| {
                waits += 1;
                Ok(())
            },
        );
        assert_eq!((result, attempts, waits), (Err(error), 1, 0));
    }
}
