//! Descriptor publication and guarded resource retirement.
use alloc::vec::Vec;
use core::mem::ManuallyDrop;

/// Reserve numbers under the held table lock. Publish neither endpoint
/// until the no-fault copy into the previously prepared output succeeds.
pub(crate) fn publish_fd_pair(
    numbers: [i32; 2],
    copy: impl FnOnce([i32; 2]) -> Result<(), ()>,
    install: impl FnOnce(),
) -> Result<(), isize> {
    let [first, second] = numbers;
    if first < 0 || first >= second || second == i32::MAX {
        return Err(-abi::errno::EMFILE);
    }
    copy(numbers).map_err(|_| -abi::errno::EFAULT)?;
    install();
    Ok(())
}

/// Retains actual resources across registry publication. Dropping an unconsumed
/// owner is an invariant violation, never an implicit synchronous notification.
/// ManuallyDrop keeps those resources protected even while the assertion unwinds.
#[must_use = "FD retirement must be explicitly finished after all registry guards"]
pub(crate) struct RetainedFdOwnerV1<T> {
    value: Option<ManuallyDrop<T>>,
}
impl<T> RetainedFdOwnerV1<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Some(ManuallyDrop::new(value)),
        }
    }
    pub(crate) fn get(&self) -> &T {
        self.value.as_ref().expect("live FD owner")
    }
    pub(crate) fn get_mut(&mut self) -> &mut T {
        self.value.as_mut().expect("live FD owner")
    }
    pub(crate) fn finish_with<R>(mut self, finish: impl FnOnce(T) -> R) -> R {
        let value = ManuallyDrop::into_inner(self.value.take().expect("one FD retirement"));
        finish(value)
    }
}
impl<T> Drop for RetainedFdOwnerV1<T> {
    fn drop(&mut self) {
        assert!(self.value.is_none(), "unconsumed FD retirement owner");
    }
}

/// The actual operation guard is consumed before any resource destructor or
/// resume callback. An errno or early-return value does not bypass retirement.
pub(crate) fn finish_after_unlock<G, T, R>(
    guard: G,
    owner: RetainedFdOwnerV1<T>,
    finish: impl FnOnce(T) -> R,
) -> R {
    drop(guard);
    owner.finish_with(finish)
}

pub(crate) fn dispatch_waiters(mut waiters: Vec<u32>, mut notify: impl FnMut(u32)) {
    waiters.sort_unstable();
    waiters.dedup();
    for pid in waiters.into_iter().filter(|pid| *pid != 0) {
        notify(pid);
    }
}

/// Consume the union of already-owned waiter buffers, in ascending PID order.
/// No allocation and no fixed cutoff; repeated PIDs across endpoints notify once.
pub(crate) fn dispatch_waiter_union<T>(
    owners: &mut [T],
    mut waiters: impl for<'a> FnMut(&'a mut T) -> &'a mut Vec<u32>,
    mut notify: impl FnMut(u32),
) {
    for owner in owners.iter_mut() {
        let list = waiters(owner);
        list.sort_unstable_by(|a, b| b.cmp(a));
        list.dedup();
        if list.last() == Some(&0) {
            list.pop();
        }
    }
    loop {
        let next = owners
            .iter_mut()
            .filter_map(|owner| waiters(owner).last().copied())
            .min();
        let Some(next) = next else {
            break;
        };
        for owner in owners.iter_mut() {
            let list = waiters(owner);
            if list.last() == Some(&next) {
                list.pop();
            }
        }
        notify(next);
    }
}
