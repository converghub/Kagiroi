//! Run the shared descriptor suite once, in the host library harness.
use super::descriptor_retirement::*;
use crate::ipc::channel_queue::{Pipe, PipeFdEndV1};
use crate::sync::Mutex;
use alloc::vec::Vec;
use alloc::{sync::Arc, vec};
use core::sync::atomic::{AtomicUsize, Ordering};

struct EndpointOwner<'a> {
    pipe: Arc<Mutex<Pipe>>,
    end: PipeFdEndV1,
    proc_state: &'a Mutex<()>,
    shared_state: &'a Mutex<()>,
    callbacks: &'a AtomicUsize,
    releases: &'a AtomicUsize,
}
impl Drop for EndpointOwner<'_> {
    fn drop(&mut self) {
        let waiters = self.pipe.lock().release_fd_end(self.end);
        self.releases.fetch_add(1, Ordering::SeqCst);
        dispatch_waiters(waiters, |pid| {
            assert_eq!(pid, 4108);
            assert!(self.proc_state.try_lock().is_some());
            assert!(self.shared_state.try_lock().is_some());
            let pipe = self.pipe.try_lock().expect("pipe released before callback");
            assert!(pipe.closed_write);
            assert_eq!(pipe.buf.iter().copied().collect::<Vec<_>>(), b"kept bytes");
            self.callbacks.fetch_add(1, Ordering::SeqCst);
        });
    }
}

#[test]
fn both_pipe_numbers_precede_publication_and_failure_has_no_install_effect() {
    let mut installed = 0;
    assert_eq!(
        publish_fd_pair([7, 10], |_| Err(()), || installed += 1),
        Err(-abi::errno::EFAULT)
    );
    publish_fd_pair(
        [7, 10],
        |numbers| {
            assert_eq!(numbers, [7, 10]);
            Ok(())
        },
        || installed += 1,
    )
    .unwrap();
    assert_eq!(
        publish_fd_pair(
            [i32::MAX - 1, i32::MAX],
            |_| panic!("copy with no room"),
            || installed += 1
        ),
        Err(-abi::errno::EMFILE)
    );
    assert_eq!(installed, 1);
}

#[test]
fn actual_endpoint_retirement_releases_all_guards_before_callback_once() {
    let proc_state = Mutex::new(());
    let shared_state = Mutex::new(());
    let callbacks = AtomicUsize::new(0);
    let releases = AtomicUsize::new(0);
    let pipe = Arc::new(Mutex::new(Pipe::new()));
    {
        let mut p = pipe.lock();
        p.buf.extend(b"kept bytes");
        p.retain_fd_end(PipeFdEndV1::Write);
        p.register_read_waiter(4108);
        p.register_read_waiter(4108);
        p.register_read_waiter(0);
    }
    let guards = (proc_state.lock(), shared_state.lock(), pipe.lock());
    let mut owner = RetainedFdOwnerV1::new(EndpointOwner {
        pipe: pipe.clone(),
        end: PipeFdEndV1::Write,
        proc_state: &proc_state,
        shared_state: &shared_state,
        callbacks: &callbacks,
        releases: &releases,
    });
    assert_eq!(Arc::strong_count(&owner.get().pipe), 2);
    owner.get_mut().end = PipeFdEndV1::Write;
    finish_after_unlock(guards, owner, drop);
    assert_eq!(callbacks.load(Ordering::SeqCst), 1);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
    assert_eq!(Arc::strong_count(&pipe), 1);
    assert_eq!(pipe.lock().write_end_refs, 0);
}

#[test]
fn last_endpoint_moves_full_waiter_storage_and_keeps_other_refs_and_bytes() {
    let mut p = Pipe::new();
    p.buf.extend(b"unread");
    p.retain_fd_end(PipeFdEndV1::Read);
    p.retain_fd_end(PipeFdEndV1::Write);
    p.retain_fd_end(PipeFdEndV1::Write);
    p.read_waiters = (1..=1025).collect();
    p.register_write_waiter(77);
    let pointer = p.read_waiters.as_ptr();
    let capacity = p.read_waiters.capacity();
    assert!(p.release_fd_end(PipeFdEndV1::Write).is_empty());
    assert!(!p.closed_write);
    let waiters = p.release_fd_end(PipeFdEndV1::Write);
    assert_eq!(waiters.len(), 1025);
    assert_eq!(waiters.as_ptr(), pointer);
    assert_eq!(waiters.capacity(), capacity);
    assert!(p.read_waiters_snapshot().is_empty());
    assert_eq!(p.read_end_refs, 1);
    assert_eq!(p.write_waiters_snapshot(), [77]);
    p.unregister_read_waiter(1);
    p.unregister_write_waiter(77);
    assert!(p.write_waiters_snapshot().is_empty());
    assert_eq!(p.buf.iter().copied().collect::<Vec<_>>(), b"unread");
    assert!(p.release_fd_end(PipeFdEndV1::Write).is_empty());
    assert!(p.release_fd_end(PipeFdEndV1::Read).is_empty());
    assert!(p.closed_read);
}

#[test]
fn mixed_endpoint_batch_finalizes_before_sorted_deduplicated_union_notification() {
    let mut a = Pipe::new();
    let mut b = Pipe::new();
    a.retain_fd_end(PipeFdEndV1::Read);
    a.retain_fd_end(PipeFdEndV1::Write);
    b.retain_fd_end(PipeFdEndV1::Write);
    a.read_waiters = vec![4108, 7, 4108, 0];
    a.write_waiters = vec![7, 9];
    b.read_waiters = vec![9, 4108];
    let mut lists = [
        a.release_fd_end(PipeFdEndV1::Read),
        b.release_fd_end(PipeFdEndV1::Write),
        a.release_fd_end(PipeFdEndV1::Write),
    ];
    let pointers = lists.each_ref().map(|v| v.as_ptr());
    let capacities = lists.each_ref().map(|v| v.capacity());
    let mut seen = Vec::new();
    dispatch_waiter_union(
        &mut lists,
        |v| v,
        |pid| {
            assert!(a.closed_read && a.closed_write && b.closed_write);
            seen.push(pid);
        },
    );
    assert_eq!(seen, [7, 9, 4108]);
    for (i, list) in lists.iter().enumerate() {
        assert!(list.is_empty());
        assert_eq!(list.as_ptr(), pointers[i]);
        assert_eq!(list.capacity(), capacities[i]);
    }
}

#[test]
fn dup_same_pipe_establishes_successor_before_predecessor_retirement() {
    let mut pipe = Pipe::new();
    pipe.retain_fd_end(PipeFdEndV1::Read);
    pipe.retain_fd_end(PipeFdEndV1::Write);
    pipe.register_read_waiter(4108);
    pipe.retain_fd_end(PipeFdEndV1::Write); // exact replacement established
    assert!(pipe.release_fd_end(PipeFdEndV1::Write).is_empty());
    assert!(!pipe.closed_write);
    assert_eq!(pipe.write_end_refs, 1);
    let waiters = pipe.release_fd_end(PipeFdEndV1::Write);
    assert_eq!(waiters, [4108]);
    assert!(pipe.closed_write);
    assert_eq!(pipe.read_end_refs, 1);
}
