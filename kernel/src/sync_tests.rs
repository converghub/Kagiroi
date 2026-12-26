use super::sync::*;

#[test]
fn sharers_coexist_and_keep_an_exclusive_holder_out() {
    static LOCK: SharedMutex<u32> = SharedMutex::new(5);
    let first = LOCK.lock_shared();
    let second = LOCK.lock_shared();
    assert_eq!(*first + *second, 10);
    assert!(LOCK.try_lock().is_none());
    drop(first);
    // One remaining sharer still excludes the exclusive holder.
    assert!(LOCK.try_lock().is_none());
    drop(second);
    let mut exclusive = LOCK.try_lock().expect("no sharer remains");
    *exclusive = 6;
    // A refused attempt withdrew its announcement; a held one has not.
    assert!(LOCK.writer_announced());
    drop(exclusive);
    assert!(!LOCK.writer_announced());
    assert_eq!(*LOCK.lock_shared(), 6);
}

#[test]
fn an_exclusive_acquire_waits_for_sharers_and_holds_later_ones_back() {
    extern crate std;
    use std::sync::mpsc;
    use std::time::Duration;
    static LOCK: SharedMutex<u32> = SharedMutex::new(0);
    let sharer = LOCK.lock_shared();
    let (exclusive_done, exclusive_done_rx) = mpsc::channel();
    let exclusive = std::thread::spawn(move || {
        *LOCK.lock() += 1;
        exclusive_done.send(()).unwrap();
    });
    // The acquire is announced, and cannot finish under the sharer.
    while !LOCK.writer_announced() {
        std::thread::yield_now();
    }
    assert!(
        exclusive_done_rx
            .recv_timeout(Duration::from_millis(20))
            .is_err()
    );
    // A sharer that arrives after the announcement stands back, so the
    // exclusive holder is not kept out by a stream of new sharers.
    let (late_value, late_value_rx) = mpsc::channel();
    let late = std::thread::spawn(move || {
        late_value.send(*LOCK.lock_shared()).unwrap();
    });
    assert!(
        late_value_rx
            .recv_timeout(Duration::from_millis(20))
            .is_err()
    );
    drop(sharer);
    exclusive_done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the exclusive holder runs once the sharer leaves");
    // The late sharer observes the exclusive holder's completed update.
    assert_eq!(
        late_value_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        1
    );
    exclusive.join().unwrap();
    late.join().unwrap();
    assert_eq!(LOCK.reader_count(), 0);
}

/// The evid03 run3 cycle shape: one CPU holds the second lock and waits
/// for the first while the observer holds the first and needs the second.
/// Resolving after release lets both finish; resolving under the first
/// guard would wait forever, which the bounded join reports as a failure.
#[test]
fn a_resolver_lock_held_by_a_waiter_on_the_guarded_lock_does_not_cycle() {
    extern crate std;
    use std::sync::mpsc;
    use std::time::Duration;
    static TABLE: Mutex<u32> = Mutex::new(1);
    static META: Mutex<u32> = Mutex::new(2);
    let (table_held, table_held_rx) = mpsc::channel();
    let (meta_held, meta_held_rx) = mpsc::channel();
    let (done, done_rx) = mpsc::channel();
    let observer = std::thread::spawn(move || {
        let table = TABLE.lock();
        table_held.send(()).unwrap();
        meta_held_rx.recv().unwrap();
        let value = observe_then_resolve(table, |t| **t, |t| t + *META.lock());
        done.send(value).unwrap();
    });
    let other = std::thread::spawn(move || {
        table_held_rx.recv().unwrap();
        let meta = META.lock();
        meta_held.send(()).unwrap();
        // Waits for the observer's TABLE guard while holding META.
        let table = TABLE.lock();
        *table + *meta
    });
    let value = done_rx
        .recv_timeout(Duration::from_secs(20))
        .expect("resolver must not wait on META beneath the TABLE guard");
    assert_eq!(value, 3);
    assert_eq!(other.join().unwrap(), 3);
    observer.join().unwrap();
}

fn owner<T: ?Sized>(mutex: &Mutex<T>) -> Option<abi::stop_record::lock_owner::LockOwnerV1> {
    abi::stop_record::lock_owner::decode(mutex.owner_word())
}

#[test]
fn owner_word_names_the_acquiring_site_until_release() {
    let mutex = Mutex::new(5u32);
    assert_eq!(owner(&mutex), None);
    let line = line!() + 1;
    let mut guard = mutex.lock();
    *guard += 1;
    let held = owner(&mutex).unwrap();
    assert_eq!(held.line, u64::from(line));
    assert_eq!(
        held.file_low32,
        abi::stop_record::file_id(file!().as_bytes()) & 0xffff_ffff
    );
    // A refused try_lock leaves the current owner in place.
    assert!(mutex.try_lock().is_none());
    assert_eq!(owner(&mutex), Some(held));
    drop(guard);
    assert_eq!(owner(&mutex), None);
    let line = line!() + 1;
    let guard = mutex.try_lock().unwrap();
    assert_eq!((*guard, owner(&mutex).unwrap().line), (6, u64::from(line)));
    drop(guard);
    assert_eq!(owner(&mutex), None);
}
