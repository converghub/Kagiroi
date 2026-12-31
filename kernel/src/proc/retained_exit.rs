//! Terminal intents and exact membership of a retiring execution group.

/// The exact subject retained at the exception-return frontier. An ordinary
/// thread exit does not wait for or retire other live threads in the group.
#[cfg(any(all(target_arch = "aarch64", kagiroi_linux_personality_active), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetainedExit {
    Thread,
    Group,
    NamespaceLeader,
}

#[cfg(any(all(target_arch = "aarch64", kagiroi_linux_personality_active), test))]
pub(crate) struct RetainedExitSlot(core::sync::atomic::AtomicU64);

#[cfg(any(all(target_arch = "aarch64", kagiroi_linux_personality_active), test))]
impl RetainedExitSlot {
    pub(crate) const fn new() -> Self {
        Self(core::sync::atomic::AtomicU64::new(0))
    }

    // A full V1 PID occupies 28 bits. Keep mode outside its namespace, and
    // preserve the complete signed status independently in the low word.
    const SCOPE_SHIFT: u32 = 60;
    const PID_MASK: u32 = abi::proc::PID_VALUE_MASK_V1;

    pub(crate) fn retain(&self, pid: u32, scope: RetainedExit, status: i32) -> bool {
        const { assert!((abi::proc::PID_VALUE_MASK_V1 as u64) < 1 << (Self::SCOPE_SHIFT - 32)) };
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return false;
        }
        let scope = match scope {
            RetainedExit::Thread => 0,
            RetainedExit::Group => 1,
            RetainedExit::NamespaceLeader => 2,
        };
        let record =
            (scope << Self::SCOPE_SHIFT) | (u64::from(pid) << 32) | u64::from(status as u32);
        self.0.store(record, core::sync::atomic::Ordering::Release);
        true
    }

    pub(crate) fn pending(&self, pid: u32) -> Option<(RetainedExit, i32)> {
        let record = self.0.load(core::sync::atomic::Ordering::Acquire);
        if pid == 0 || ((record >> 32) as u32 & Self::PID_MASK) != pid {
            return None;
        }
        let scope = match record >> Self::SCOPE_SHIFT {
            0 => RetainedExit::Thread,
            1 => RetainedExit::Group,
            2 => RetainedExit::NamespaceLeader,
            _ => return None,
        };
        Some((scope, record as i32))
    }

    pub(crate) fn finish(&self, pid: u32) {
        use core::sync::atomic::Ordering;
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |record| {
                (pid != 0 && ((record >> 32) as u32 & Self::PID_MASK) == pid).then_some(0)
            });
    }
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FencedExitGroup {
    Covered,
    NewMember,
    CallerAbsent,
}

/// Decide only after a full-PID fence is acquired, before the first release.
#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
pub(crate) fn classify_fenced_exit_group(
    caller: u32,
    fenced: &[u32],
    live: &[u32],
) -> FencedExitGroup {
    if !live.contains(&caller) {
        FencedExitGroup::CallerAbsent
    } else if live.iter().all(|tid| fenced.binary_search(tid).is_ok()) {
        FencedExitGroup::Covered
    } else {
        FencedExitGroup::NewMember
    }
}

/// Release a process on behalf of a caller that cannot come back for it. A
/// program that ends elsewhere refuses every other release for a moment, and a
/// refused release has changed nothing: it is asked for again, a bounded
/// number of times. `wait` must leave this processor able to answer the others
/// meanwhile, and the caller must hold nothing that an exit waits for.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn release_outlasting_an_exit<T, E>(
    mut release: impl FnMut() -> Result<T, E>,
    refused_for_now: impl Fn(&E) -> bool,
    mut wait: impl FnMut(),
) -> Result<T, E> {
    const TRIES: u32 = 2048;
    for _ in 0..TRIES {
        match release() {
            Err(error) if refused_for_now(&error) => wait(),
            answer => return answer,
        }
    }
    release()
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
static TERMINAL_INTENTS: [RetainedExitSlot; abi::proc::PID_SLOT_COUNT_V1] =
    [const { RetainedExitSlot::new() }; abi::proc::PID_SLOT_COUNT_V1];

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn retain(pid: u32, scope: RetainedExit, status: i32) {
    if !try_retain(pid, scope, status) {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
}

/// `retain` for a thread that may end at any moment: `false` once it did.
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn try_retain(pid: u32, scope: RetainedExit, status: i32) -> bool {
    // Hold the process table across installation: a late publisher cannot
    // replace the retained intent of a newer occupant of this same slot.
    let table = crate::proc::PROC_TABLE.lock();
    table.get_opt(pid).is_some()
        && TERMINAL_INTENTS[abi::proc::pid_slot_v1(pid)].retain(pid, scope, status)
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn pending(pid: u32) -> Option<(RetainedExit, i32)> {
    TERMINAL_INTENTS[abi::proc::pid_slot_v1(pid)].pending(pid)
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn finish(pid: u32) {
    TERMINAL_INTENTS[abi::proc::pid_slot_v1(pid)].finish(pid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_exit_preserves_scope_status_and_full_incarnation() {
        let slot = RetainedExitSlot::new();
        let first = (1 << abi::proc::PID_INDEX_BITS_V1) | 17;
        let next = first + (1 << abi::proc::PID_INDEX_BITS_V1);
        for (scope, status) in [
            (RetainedExit::Thread, -1),
            (RetainedExit::Group, i32::MIN),
            (RetainedExit::NamespaceLeader, 191),
        ] {
            assert!(slot.retain(first, scope, status));
            assert_eq!(slot.pending(first), Some((scope, status)));
            assert_eq!(slot.pending(next), None);
            slot.finish(next);
            assert_eq!(slot.pending(first), Some((scope, status)));
            slot.finish(first);
            assert_eq!(slot.pending(first), None);
        }
        assert!(slot.retain(next, RetainedExit::Thread, i32::MAX));
        slot.finish(first);
        assert_eq!(slot.pending(next), Some((RetainedExit::Thread, i32::MAX)));
        assert!(!slot.retain(0, RetainedExit::Group, 0));
        assert!(!slot.retain(first | (1 << 31), RetainedExit::Thread, 0));
        assert_eq!(slot.pending(next), Some((RetainedExit::Thread, i32::MAX)));
    }
    /// An image that could not be loaded was given up on the first refusal
    /// and stayed behind, half made, while another program was ending.
    #[test]
    fn a_half_made_program_is_released_once_the_exit_elsewhere_has_passed() {
        // The exit passes only once this processor has answered it.
        let answered = core::cell::Cell::new(0);
        assert_eq!(
            release_outlasting_an_exit(
                || if answered.get() < 2 {
                    Err("busy")
                } else {
                    Ok(7)
                },
                |error| *error == "busy",
                || answered.set(answered.get() + 1),
            ),
            Ok(7)
        );
        assert_eq!(answered.get(), 2);
        let mut calls = 0;
        let mut refused = |error: &'static str| {
            calls = 0;
            let answer: Result<(), _> = release_outlasting_an_exit(
                || {
                    calls += 1;
                    Err(error)
                },
                |error| *error == "busy",
                || {},
            );
            (answer, calls)
        };
        assert_eq!(refused("gone"), (Err("gone"), 1));
        assert_eq!(refused("busy"), (Err("busy"), 2049));
    }

    #[test]
    fn group_exit_refreshes_exact_members_and_replans_only_before_release() {
        use super::{FencedExitGroup::*, classify_fenced_exit_group as classify};
        let caller = 180236;
        let fenced = [131087, 155662, 180236, 184333];
        assert_eq!(
            classify(caller, &fenced, &[131087, caller, 184333]),
            Covered
        );
        assert_eq!(classify(caller, &fenced, &[131087, 184333]), CallerAbsent);
        assert_eq!(
            classify(caller, &fenced, &[caller, 155662 + 4096]),
            NewMember
        );
        assert_eq!(classify(caller, &[caller], &[caller]), Covered);
    }
}
