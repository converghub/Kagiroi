//! Wait queue operations over admitted futex keys.
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};

/// futex table can contain other processes at the same virtual address.
pub(crate) fn take_shared_joiner(
    waiters: &mut VecDeque<u32>,
    exiting: u32,
    members: &[u32],
) -> Option<u32> {
    let index = waiters
        .iter()
        .position(|tid| *tid != exiting && members.contains(tid))?;
    waiters.remove(index)
}

/// Detach waiters in FIFO order while the caller holds the registry lock.
pub(crate) fn take_futex_waiters(
    queues: &mut BTreeMap<(u32, u64), VecDeque<u32>>,
    key: (u32, u64),
    wake_count: u32,
    target: Option<((u32, u64), u32)>,
) -> (VecDeque<u32>, u32, usize) {
    fn prefix(queue: &mut VecDeque<u32>, count: u32) -> VecDeque<u32> {
        if count as usize >= queue.len() {
            core::mem::take(queue)
        } else {
            queue.drain(..count as usize).collect()
        }
    }
    let Some(source) = queues.get_mut(&key) else {
        return (VecDeque::new(), 0, 0);
    };
    let before = source.len();
    let wake = prefix(source, wake_count);
    let mut moving = target
        .map(|(_, count)| prefix(source, count))
        .unwrap_or_default();
    if source.is_empty() {
        queues.remove(&key);
    }
    let moved = moving.len() as u32;
    if let Some((target_key, _)) = target.filter(|_| moved != 0) {
        let dst = queues.entry(target_key).or_default();
        // Registration keeps each queue unique. Only another populated
        // queue can already contain a waiter being moved.
        if dst.is_empty() {
            *dst = moving;
        } else {
            if key != target_key {
                if moving.len() == 1 {
                    moving.retain(|tid| !dst.contains(tid));
                } else {
                    let existing: BTreeSet<_> = dst.iter().copied().collect();
                    moving.retain(|tid| !existing.contains(tid));
                }
            }
            dst.append(&mut moving);
        }
    }
    (wake, moved, before)
}

/// Detach up to `wake_count` waiters whose wait mask shares a bit with the
/// wake's, in FIFO order; the others keep their places.
pub(crate) fn take_masked_futex_waiters(
    queues: &mut BTreeMap<(u32, u64), VecDeque<u32>>,
    key: (u32, u64),
    wake_count: u32,
    matches: impl Fn(u32) -> bool,
) -> VecDeque<u32> {
    let Some(queue) = queues.get_mut(&key) else {
        return VecDeque::new();
    };
    let mut wake = VecDeque::new();
    let mut kept = VecDeque::new();
    while let Some(tid) = queue.pop_front() {
        if (wake.len() as u64) < u64::from(wake_count) && matches(tid) {
            wake.push_back(tid);
        } else {
            kept.push_back(tid);
        }
    }
    if kept.is_empty() {
        queues.remove(&key);
    } else {
        *queue = kept;
    }
    wake
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod live {
    use crate::sched::waitset;
    use crate::sync::Mutex;
    use alloc::collections::{BTreeMap, VecDeque};
    use core::sync::atomic::{AtomicU32, Ordering};

    type FutexKey = (u32, u64);
    static FUTEX_WAITERS: Mutex<BTreeMap<FutexKey, VecDeque<u32>>> = Mutex::new(BTreeMap::new());
    /// The mask of each PID's current futex wait (`abi::linux_futex`).
    static FUTEX_WAIT_MASKS: [AtomicU32; crate::proc::MAX_ENVS] =
        [const { AtomicU32::new(u32::MAX) }; crate::proc::MAX_ENVS];
    fn key(scope: u32, uaddr: u64) -> FutexKey {
        (scope, uaddr & !0x3)
    }

    pub(crate) fn register(pid: u32, scope: u32, uaddr: u64, mask: u32) {
        let key = key(scope, uaddr);
        let mut registry = FUTEX_WAITERS.lock();
        // Wake publication uses the same lock. A prior enrollment cannot
        // publish its readiness after this one has drained the stale bit.
        remove_waiter(&mut registry, pid);
        waitset::pop_ready(pid, abi::waitset::WAITSET_FUTEX);
        FUTEX_WAIT_MASKS[crate::proc::pid_index(pid)].store(mask, Ordering::Release);
        registry.entry(key).or_default().push_back(pid);
    }

    fn remove_waiter(registry: &mut BTreeMap<FutexKey, VecDeque<u32>>, pid: u32) {
        registry.retain(|_, waiters| {
            waiters.retain(|tid| *tid != pid);
            !waiters.is_empty()
        });
    }

    /// Withdraw by exact subject, including a wait moved to another word by
    /// CMP_REQUEUE. Return a wake published before this withdrawal.
    pub(crate) fn futex_disarm(pid: u32) -> isize {
        let mut registry = FUTEX_WAITERS.lock();
        remove_waiter(&mut registry, pid);
        (waitset::pop_ready(pid, abi::waitset::WAITSET_FUTEX) != 0) as isize
    }

    // A shared WAIT_BITSET for a TLS tid must only be signalled for a thread
    // sharing that address space. Equal virtual addresses in another process
    // can be present in the legacy shared wait map.
    pub(crate) fn wake_joiner(pid: u32, uaddr: u64, members: &[u32]) -> Option<u32> {
        let key = key(0, uaddr);
        let target = {
            let mut registry = FUTEX_WAITERS.lock();
            let waiters = registry.get_mut(&key)?;
            let target = super::take_shared_joiner(waiters, pid, members)?;
            if waiters.is_empty() {
                registry.remove(&key);
            }
            waitset::signal(target, abi::waitset::WAITSET_FUTEX);
            target
        };
        crate::sched::wake_pid(target);
        Some(target)
    }

    /// Wake up to `n` waiters whose wait mask shares a bit with `mask`.
    pub(crate) fn wake(uaddr: u64, scope: u32, n: u32, mask: u32) -> u32 {
        let key = key(scope, uaddr);
        let wake = {
            let mut registry = FUTEX_WAITERS.lock();
            let wake = super::take_masked_futex_waiters(&mut registry, key, n, |tid| {
                FUTEX_WAIT_MASKS[crate::proc::pid_index(tid)].load(Ordering::Acquire) & mask != 0
            });
            for &tid in &wake {
                waitset::signal(tid, abi::waitset::WAITSET_FUTEX);
            }
            wake
        };
        futex_resume_waiters(wake)
    }

    pub(crate) fn futex_resume_waiters(wake: VecDeque<u32>) -> u32 {
        for tid in wake.iter().copied() {
            crate::sched::wake_pid(tid);
        }
        wake.len() as u32
    }

    /// The compare-and-requeue mechanism's step under the futex lock: `holds`
    /// compares the word there; the waiters to resume are returned with the
    /// number moved.
    pub(crate) fn futex_take_for_requeue(
        scope: u32,
        from_uaddr: u64,
        wake_n: u32,
        to_uaddr: u64,
        requeue_n: u32,
        holds: impl FnOnce() -> Result<(), isize>,
    ) -> Result<(VecDeque<u32>, u32), isize> {
        let from_key = key(scope, from_uaddr);
        let target = (to_uaddr != 0 && requeue_n != 0).then(|| (key(scope, to_uaddr), requeue_n));
        let mut registry = FUTEX_WAITERS.lock();
        holds()?;
        let (wake, moved, _) = super::take_futex_waiters(&mut registry, from_key, wake_n, target);
        for &tid in &wake {
            waitset::signal(tid, abi::waitset::WAITSET_FUTEX);
        }
        Ok((wake, moved))
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use live::{
    futex_disarm, futex_resume_waiters, futex_take_for_requeue, register, wake, wake_joiner,
};

#[cfg(test)]
mod tests {
    #[test]
    fn futex_bulk_wake_and_requeue_keep_order_counts_and_whole_queue_storage() {
        use super::take_futex_waiters;
        use alloc::collections::{BTreeMap, VecDeque};
        let mut queues = BTreeMap::new();
        let src = (1, 64);
        let dst = (1, 68);
        queues.insert(src, VecDeque::from([1, 2, 3, 4, 5]));
        queues.insert(dst, VecDeque::from([3]));
        let (wake, moved, before) = take_futex_waiters(&mut queues, src, 1, Some((dst, 3)));
        assert_eq!((moved, before), (3, 5));
        assert_eq!(wake, [1]);
        assert_eq!(queues[&src], [5]);
        assert_eq!(queues[&dst], [3, 2, 4]);
        take_futex_waiters(&mut queues, dst, 0, Some((dst, 1)));
        assert_eq!(queues[&dst], [2, 4, 3]);

        let bulk: VecDeque<_> = (0..4096).collect();
        let start = bulk.front().unwrap() as *const u32;
        queues.insert(src, bulk);
        let (wake, moved, before) = take_futex_waiters(&mut queues, src, u32::MAX, None);
        assert_eq!((moved, before), (0, 4096));
        assert_eq!(wake.front().unwrap() as *const u32, start);
        assert!(wake.into_iter().eq(0..4096));
        assert!(!queues.contains_key(&src));
    }

    #[test]
    fn a_masked_wake_takes_only_intersecting_waiters_in_order() {
        use super::take_masked_futex_waiters;
        use alloc::collections::{BTreeMap, VecDeque};
        let mask = |tid: u32| if tid % 2 == 0 { 0b01 } else { 0b10 };
        let mut queues = BTreeMap::new();
        let key = (1, 64);
        queues.insert(key, VecDeque::from([1, 2, 3, 4, 5]));
        let wake = take_masked_futex_waiters(&mut queues, key, 2, |tid| mask(tid) & 0b10 != 0);
        assert_eq!(wake, [1, 3]);
        assert_eq!(queues[&key], [2, 4, 5]);
        let none = take_masked_futex_waiters(&mut queues, key, u32::MAX, |_| false);
        assert!(none.is_empty());
        assert_eq!(queues[&key], [2, 4, 5]);
        let all = take_masked_futex_waiters(&mut queues, key, u32::MAX, |_| true);
        assert_eq!(all, [2, 4, 5]);
        assert!(!queues.contains_key(&key));
        assert!(take_masked_futex_waiters(&mut queues, key, 1, |_| true).is_empty());
    }

    #[test]
    fn shared_join_removes_only_one_exact_member_at_the_same_address() {
        let exiting = 4107;
        let first = 8201;
        let second = 4110;
        let foreign = first + 4096;
        let mut waiters = alloc::collections::VecDeque::from([foreign, exiting, first, second]);
        assert_eq!(
            super::take_shared_joiner(&mut waiters, exiting, &[exiting]),
            None
        );
        assert_eq!(
            super::take_shared_joiner(&mut waiters, exiting, &[exiting, first, second]),
            Some(first)
        );
        assert_eq!(waiters, [foreign, exiting, second]);
    }
}
