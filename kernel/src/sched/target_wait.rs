//! One-shot notification for a generation-bound exit wait.

use crate::sync::Mutex;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

struct WaitRegistry {
    by_target: BTreeMap<u32, Vec<u32>>,
    by_waiter: BTreeMap<u32, Vec<u32>>,
}

impl WaitRegistry {
    const fn new() -> Self {
        Self {
            by_target: BTreeMap::new(),
            by_waiter: BTreeMap::new(),
        }
    }
}

static WAIT_REGISTRY: Mutex<WaitRegistry> = Mutex::new(WaitRegistry::new());

pub(crate) fn take_waiters_for_target(target_pid: u32) -> Vec<u32> {
    let mut reg = WAIT_REGISTRY.lock();
    let waiters = reg.by_target.remove(&target_pid).unwrap_or_default();
    for waiter_pid in waiters.iter().copied() {
        if reg
            .by_waiter
            .get(&waiter_pid)
            .map(|targets| targets.contains(&target_pid))
            .unwrap_or(false)
        {
            clear_wait_registration_locked(&mut reg, waiter_pid);
        }
    }
    waiters
}

fn clear_wait_registration_locked(reg: &mut WaitRegistry, waiter_pid: u32) {
    let Some(prev_targets) = reg.by_waiter.remove(&waiter_pid) else {
        return;
    };
    for prev_target in prev_targets {
        if let Some(waiters) = reg.by_target.get_mut(&prev_target) {
            waiters.retain(|pid| *pid != waiter_pid);
            if waiters.is_empty() {
                reg.by_target.remove(&prev_target);
            }
        }
    }
}

pub(crate) fn register_wait_pids(waiter_pid: u32, target_pids: &[u32]) {
    if waiter_pid == 0 {
        return;
    }
    let mut reg = WAIT_REGISTRY.lock();
    clear_wait_registration_locked(&mut reg, waiter_pid);
    let mut registered = Vec::new();
    for target_pid in target_pids.iter().copied() {
        if target_pid == 0 || target_pid == waiter_pid || registered.contains(&target_pid) {
            continue;
        }
        let waiters = reg.by_target.entry(target_pid).or_default();
        if !waiters.contains(&waiter_pid) {
            waiters.push(waiter_pid);
        }
        registered.push(target_pid);
    }
    if !registered.is_empty() {
        reg.by_waiter.insert(waiter_pid, registered);
    }
}

pub(crate) fn clear_wait_pid(waiter_pid: u32) {
    let mut reg = WAIT_REGISTRY.lock();
    clear_wait_registration_locked(&mut reg, waiter_pid);
}
