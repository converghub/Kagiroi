//! The watched spin lock of development builds (`util/sync.rs`).

use crate::sync::{Mutex, STUCK_REPORTS};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn a_lock_keeps_where_it_was_taken_and_is_one_lock() {
    let lock = Mutex::new(5);
    assert!(lock.taken_at().is_none());
    let guard = lock.lock();
    let taken = lock.taken_at().expect("the place it was taken");
    assert!(taken.file().ends_with("lock_watch_tests.rs"));
    assert_eq!(taken.line(), line!() - 3);
    assert!(lock.try_lock().is_none());
    assert!(lock.is_locked());
    drop(guard);
    *lock.try_lock().expect("free again") += 1;
    assert_eq!(lock.into_inner(), 6);
}

#[test]
fn a_wait_that_spins_too_long_is_reported_once_and_still_takes_the_lock() {
    let lock = Arc::new(Mutex::new(0u32));
    let held = lock.lock();
    let before = STUCK_REPORTS.load(Ordering::Relaxed);
    let waiter = {
        let lock = Arc::clone(&lock);
        std::thread::spawn(move || {
            *lock.lock_within(1_000) += 1;
        })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while STUCK_REPORTS.load(Ordering::Relaxed) == before {
        assert!(
            std::time::Instant::now() < deadline,
            "the stuck wait was not reported"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(20));
    // Once, not on every spin after the limit.
    assert_eq!(STUCK_REPORTS.load(Ordering::Relaxed), before + 1);
    drop(held);
    waiter.join().unwrap();
    assert_eq!(*lock.lock(), 1);
}
