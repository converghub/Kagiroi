//! Parent-scoped selection and custody over native execution completions.
#[cfg(test)]
use crate::proc::exit_completion_core::{CompletionQuery, completion_ready};
#[cfg(any(kagiroi_linux_personality_active, test))]
use crate::proc::exit_completion_value::ExitPayload;
#[cfg(any(all(target_arch = "aarch64", kagiroi_linux_personality_active), test))]
use crate::proc::exit_completion_value::ExitReason;

/// Whether `value` is the record of a Linux child of the thread group
/// `parent` (and of process group `group`): the only records a parent's take
/// reads or consumes (stage B5-2).
#[cfg(any(kagiroi_linux_personality_active, test))]
pub(crate) fn child_record_matches(value: &ExitPayload, parent: u32, group: Option<u32>) -> bool {
    value.reported_pid != 0
        && value.parent == parent
        && group.is_none_or(|group| value.group == group)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn matching_children(parent: u32, group: Option<u32>) -> alloc::vec::Vec<(u32, bool)> {
    crate::proc::exit_completion::matching(|value| child_record_matches(value, parent, group))
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn child_by_reported_pid(parent: u32, reported: u32) -> Option<u32> {
    if parent == 0 || reported == 0 {
        return None;
    }
    crate::proc::exit_completion::first_matching_id(|v| {
        v.parent == parent && v.reported_pid == reported
    })
}

// PROC_STATE stays held while live children and the ledger follow their new
// parent. Staging a terminal record uses the same lock order.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn adopt_children(old_parent: u32, new_init: u32) -> bool {
    if old_parent == 0 || new_init == 0 || old_parent == new_init {
        return false;
    }
    crate::proc::exit_completion::update_payloads(|v| {
        if v.parent != old_parent {
            return false;
        }
        v.parent = new_init;
        true
    })
}

/// The children one take or arming names, as full PIDs and groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) enum Target {
    Pid(u32),
    AnyChild,
    Pgrp(u32),
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
/// One record of `target` waiting in the ledger: its full identity, the
/// number the parent sees and how it ended.
pub(crate) fn find(parent: u32, target: Target) -> Option<(u32, u32, ExitReason)> {
    let (pid, group) = selector(target);
    crate::proc::exit_completion::peek_committed(pid, |value| {
        child_record_matches(value, parent, group)
    })
    .map(|(full, value)| (full, value.reported_pid, value.reason()))
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn selector(target: Target) -> (Option<u32>, Option<u32>) {
    match target {
        Target::Pid(child) => (Some(child), None),
        Target::AnyChild => (None, None),
        Target::Pgrp(group) => (None, Some(group)),
    }
}

#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) fn take(
    parent: u32,
    target: Target,
    keep: bool,
    check_empty: bool,
    exists: impl Fn() -> bool,
    check: impl Fn() -> Result<(), isize>,
    publish: impl Fn(u32, ExitReason) -> Result<(), isize>,
) -> Result<bool, isize> {
    // Another thread can consume the record while this thread writes its
    // snapshot. Re-read a bounded number of times without holding a lock
    // across either destination copy.
    const TAKE_ATTEMPTS: usize = 8;
    for _ in 0..TAKE_ATTEMPTS {
        let Some((full, reported, reason)) = find(parent, target) else {
            if !exists() {
                return Err(-abi::errno::ECHILD);
            }
            if check_empty {
                check()?;
            }
            return Ok(false);
        };
        check()?;
        publish(reported, reason)?;
        if keep
            || crate::proc::exit_completion::consume_if(full, |value| {
                child_record_matches(value, parent, None) && value.reason() == reason
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::exit_completion_core::{CompletionState, CompletionStore};
    const CHILD: u32 = (3 << 12) | 7;

    /// Stage B5-2: a child's record is read or consumed only by its stored
    /// parent (and group); a retiring child stays visible as pending to it.
    #[test]
    fn exact_any_and_group_keep_retiring_child_without_granting_wrong_parent() {
        let mut store = CompletionStore::new();
        let payload = ExitPayload {
            status: 7,
            signal: None,
            parent: 2,
            reported_pid: 7,
            group: 9,
        };
        let owner = store.reserve(CHILD, payload).unwrap();
        for group in [None, Some(9)] {
            let targets = store
                .matching(|value| child_record_matches(value, 2, group))
                .collect::<alloc::vec::Vec<_>>();
            assert_eq!(targets, [(CHILD, false)]);
        }
        for (parent, group) in [(3, None), (2, Some(10)), (0, None)] {
            assert_eq!(
                store
                    .matching(|value| child_record_matches(value, parent, group))
                    .count(),
                0
            );
        }
        // A record without a number the parent sees is no Linux child record.
        let native = ExitPayload {
            reported_pid: 0,
            ..payload
        };
        assert!(!child_record_matches(&native, 2, None));
        assert!(store.commit(owner));
        assert!(!store.consume_if(CHILD, |value| child_record_matches(value, 3, None)));
        assert!(store.consume_if(CHILD, |value| child_record_matches(value, 2, Some(9))));
        assert_eq!(store.read(CHILD, true), CompletionState::Missing);
        assert_eq!(store.matching(|_| true).count(), 0);
    }

    #[test]
    fn readiness_never_uses_retiring_presence_and_status_is_not_truthiness() {
        assert!(!completion_ready::<i32>(CompletionQuery::Pending));
        assert!(!completion_ready::<i32>(CompletionQuery::Unavailable));
        for status in [0, 7, 137] {
            assert!(completion_ready(CompletionQuery::Completed(status)));
            assert_eq!(ExitReason::from(status).native(), status);
        }
        assert_eq!(ExitReason::Signal(9).native(), 137);
        let ordinary = ExitReason::from(137).child_record(17);
        let killed = ExitReason::Signal(9).child_record(17);
        assert_eq!(ordinary.kind, abi::child_exit::KIND_EXITED_V1);
        assert_eq!(killed.kind, abi::child_exit::KIND_KILLED_V1);
        assert_eq!((ordinary.status, killed.status), (137, 9));
        assert!(completion_ready::<i32>(CompletionQuery::Absent));
    }
}

#[cfg(kagiroi_linux_personality_active)]
use crate::proc::view_output::TaskView;
#[cfg(kagiroi_linux_personality_active)]
use alloc::{collections::BTreeMap, vec::Vec};

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn refresh_parent<T: TaskView>(
    states: &BTreeMap<u32, T>,
    pid: u32,
    mut payload: ExitPayload,
) -> ExitPayload {
    if let Some(child) = states.get(&pid) {
        payload.parent = if child.view_image().tgid == pid {
            child.view_image().ppid
        } else {
            0
        };
        payload.reported_pid = if payload.parent == 0 {
            0
        } else {
            states.get(&payload.parent).map_or_else(
                || {
                    if child.view_domain().domain_id() == 0 {
                        pid
                    } else {
                        0
                    }
                },
                |p| {
                    child
                        .view_domain()
                        .group_numbers(pid)
                        .visible(p.view_domain().domain_id())
                },
            )
        };
    }
    payload
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn live_children<T: TaskView>(
    states: &BTreeMap<u32, T>,
    parent_pid: u32,
    pgrp: Option<u32>,
) -> Vec<u32> {
    states
        .iter()
        .filter_map(|(pid, st)| {
            if *pid == 0
                || *pid == parent_pid
                || st.view_image().tgid != *pid
                || st.view_image().ppid != parent_pid
            {
                return None;
            }
            if pgrp.map(|want| st.view_group() != want).unwrap_or(false) {
                return None;
            }
            Some(*pid)
        })
        .collect()
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn with_retiring_children(
    parent: u32,
    pgrp: Option<u32>,
    candidates: Vec<u32>,
) -> Vec<u32> {
    let mut pending: Vec<u32> = {
        let proc_table = crate::proc::PROC_TABLE.lock();
        candidates
            .into_iter()
            .filter(|pid| proc_table.get_opt(*pid).is_some())
            .collect()
    };
    pending.extend(
        matching_children(parent, pgrp)
            .into_iter()
            .filter_map(|(pid, committed)| (!committed).then_some(pid)),
    );
    pending.sort_unstable();
    pending.dedup();
    pending
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn exists_exact(parent: u32, child: u32, in_registry: impl FnOnce() -> bool) -> bool {
    if child == 0 || child == parent {
        return false;
    }
    if in_registry() && crate::proc::PROC_TABLE.lock().get_opt(child).is_some() {
        return true;
    }
    matching_children(parent, None)
        .iter()
        .any(|(pid, _)| *pid == child)
}
