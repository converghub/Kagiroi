//! Bound private memory for the exact tasks sharing one data ceiling.
use crate::proc::resident_task::TASKS;
use crate::sync::Mutex;
use alloc::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct Limit {
    pub(crate) soft: u64,
    pub(crate) hard: u64,
}

pub(crate) type Handle = Arc<Mutex<Limit>>;

pub(crate) fn unbounded() -> Handle {
    Arc::new(Mutex::new(Limit {
        soft: u64::MAX,
        hard: u64::MAX,
    }))
}

/// Read the mask, shared ceiling and active grants of the same task.
pub(crate) fn own_signal_and_data_facts(pid: u32) -> (u64, u64, u64, u64) {
    let states = TASKS.lock();
    let Some(state) = states.get(&pid) else {
        let none = abi::self_resource_facts::DATA_UNLIMITED_V1;
        return (0, none, none, 0);
    };
    let data = *state.data_limits.lock();
    let flags = if state.grants.browser_net.candidate().is_some() {
        abi::self_resource_facts::SELF_FACT_NETWORK_CANDIDATE_V1
    } else {
        0
    };
    (state.signals.mask(), data.soft, data.hard, flags)
}

pub(crate) fn set_data_limit(pid: u32, soft: u64, hard: u64) -> Result<isize, isize> {
    if soft > hard {
        return Err(-abi::errno::EINVAL);
    }
    // Serialize limit changes with the full mmap/mremap/brk operation for
    // this address space, including fixed replacement and move cleanup.
    let _change = crate::memory::memory_change_gate::begin(pid).ok_or(-abi::errno::EBUSY)?;
    let states = TASKS.lock();
    let owner = &states.get(&pid).ok_or(-abi::errno::ESRCH)?.data_limits;
    let mut current = owner.lock();
    if hard > current.hard {
        return Err(-abi::errno::EPERM);
    }
    *current = Limit {
        soft: soft,
        hard: hard,
    };
    // Fork and thread publication use this same state lock. A thread
    // becoming runnable after this call sees the published byte limit.
    for (&tid, state) in states.iter() {
        if Arc::ptr_eq(owner, &state.data_limits) {
            crate::memory::proc_mem::set_private_data_ceiling(tid, soft);
        }
    }
    Ok(0)
}
