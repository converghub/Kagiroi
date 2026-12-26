//! Full-PID execution membership and per-thread retirement words.
use crate::sync::{Mutex, MutexGuard};
use alloc::{collections::BTreeMap, vec, vec::Vec};

#[derive(Clone, Copy)]
struct Member {
    group: u32,
    retirement_word: u64,
}

static MEMBERS: Mutex<BTreeMap<u32, Member>> = Mutex::new(BTreeMap::new());
static ROSTERS: Mutex<BTreeMap<u32, Vec<u32>>> = Mutex::new(BTreeMap::new());

fn with_entry<T>(pid: u32, update: impl FnOnce(&mut Member) -> T) -> T {
    let mut rows = MEMBERS.lock();
    let entry = rows.entry(pid).or_insert(Member {
        group: pid,
        retirement_word: 0,
    });
    if entry.group == 0 {
        entry.group = pid;
    }
    update(entry)
}

pub(crate) fn leader_or_enroll(pid: u32) -> u32 {
    if pid == 0 {
        0
    } else {
        with_entry(pid, |member| member.group)
    }
}

pub(crate) fn leader(pid: u32) -> u32 {
    MEMBERS.lock().get(&pid).map_or(
        pid,
        |member| {
            if member.group != 0 { member.group } else { pid }
        },
    )
}

pub(crate) fn enrolled(pid: u32) -> bool {
    MEMBERS.lock().contains_key(&pid)
}

pub(crate) fn birth(pid: u32, group: u32) {
    MEMBERS.lock().insert(
        pid,
        Member {
            group,
            retirement_word: 0,
        },
    );
}

pub(crate) fn set_retirement_word(pid: u32, value: u64) {
    if pid != 0 {
        with_entry(pid, |member| member.retirement_word = value);
    }
}

pub(crate) fn take_retirement_word(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }
    // Looking up a retiring execution must never resurrect its row.
    MEMBERS
        .lock()
        .get_mut(&pid)
        .map_or(0, |member| core::mem::take(&mut member.retirement_word))
}

pub(crate) fn roster(pid: u32) -> Vec<u32> {
    if pid == 0 {
        return Vec::new();
    }
    let group = leader_or_enroll(pid);
    ROSTERS
        .lock()
        .get(&group)
        .cloned()
        .unwrap_or_else(|| vec![pid])
}

/// Observe the same fallback as roster without allocating a copy of all members.
pub(crate) fn roster_len(pid: u32) -> usize {
    if pid == 0 {
        return 0;
    }
    let group = leader_or_enroll(pid);
    ROSTERS.lock().get(&group).map_or(1, Vec::len)
}

pub(crate) fn count_group(group: u32) -> usize {
    MEMBERS
        .lock()
        .values()
        .filter(|member| member.group == group)
        .count()
}

pub(crate) fn is_single(pid: u32) -> Option<bool> {
    let rows = MEMBERS.lock();
    let group = rows.get(&pid)?.group;
    Some(rows.values().filter(|member| member.group == group).count() == 1)
}

pub(crate) fn enrolled_group(pid: u32) -> Option<(u32, Vec<u32>)> {
    let rows = MEMBERS.lock();
    let group = rows.get(&pid)?.group;
    let members = rows
        .iter()
        .filter_map(|(&tid, row)| (row.group == group).then_some(tid))
        .collect();
    Some((group, members))
}

/// The child cannot run before publication of its external task number.
pub(crate) fn register_clone(
    parent: u32,
    child: u32,
    retirement_word: u64,
    publish_task_number: impl FnOnce(u32),
) -> u32 {
    let group = {
        let mut rows = MEMBERS.lock();
        let parent_row = rows.entry(parent).or_insert(Member {
            group: parent,
            retirement_word: 0,
        });
        let group = if parent_row.group == 0 {
            parent
        } else {
            parent_row.group
        };
        rows.insert(
            child,
            Member {
                group,
                retirement_word,
            },
        );
        group
    };
    publish_task_number(group);
    let mut groups = ROSTERS.lock();
    let members = groups.entry(group).or_default();
    for pid in [parent, child] {
        if !members.contains(&pid) {
            members.push(pid);
        }
    }
    group
}

pub(crate) fn retire(pid: u32) -> (u32, usize) {
    let group = {
        let mut rows = MEMBERS.lock();
        let removed = rows.remove(&pid);
        if removed.is_some_and(|row| row.group != 0 && row.group != pid) {
            crate::proc::publish_public_task_tag(pid, pid);
        }
        removed.map_or(pid, |row| row.group)
    };
    let mut groups = ROSTERS.lock();
    let remain = groups.get_mut(&group).map_or(0, |members| {
        members.retain(|tid| *tid != pid);
        members.len()
    });
    if remain == 0 {
        groups.remove(&group);
    }
    (group, remain)
}

/// Keeps the exact row across an image selection. Its teardown word only
/// becomes inaccessible after the new image has been selected.
pub(crate) struct RestartGuard(MutexGuard<'static, BTreeMap<u32, Member>>);

pub(crate) fn try_restart() -> Option<RestartGuard> {
    MEMBERS.try_lock().map(RestartGuard)
}

impl RestartGuard {
    pub(crate) fn group(&self, pid: u32) -> Option<u32> {
        self.0.get(&pid).map(|member| member.group)
    }

    pub(crate) fn clear_retirement_word(&mut self, pid: u32) {
        self.0
            .get_mut(&pid)
            .expect("prepared execution membership")
            .retirement_word = 0;
    }
}
