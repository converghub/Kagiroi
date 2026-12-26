use ioos::sched::{
    self, MAX_CORES_SUPPORTED, Policy, RunqueueCoreSnapshot, SCHED_DIFF_MAX_BATCH, SchedDiffEntry,
    SchedDiffKind,
};
use std::sync::{Mutex, MutexGuard};

static SCHED_TEST_LOCK: Mutex<()> = Mutex::new(());

fn sched_test_lock() -> MutexGuard<'static, ()> {
    SCHED_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn snapshot_runqueues_reports_head_tasks() {
    let _guard = sched_test_lock();
    sched::reset();
    sched::set_policy_core(0, Policy::RoundRobin);
    sched::add_task_core(10, 1, 0).unwrap();
    sched::add_task_core(20, 2, 0).unwrap();

    let mut buf = [RunqueueCoreSnapshot::default(); MAX_CORES_SUPPORTED];
    let count = sched::snapshot_runqueues(&mut buf);
    assert!(count >= 1);
    let core0 = &buf[0];
    assert_eq!(core0.core, 0);
    assert_eq!(core0.policy, Policy::RoundRobin);
    assert_eq!(core0.active_len, 2);
    assert_eq!(core0.tasks[0].pid, 10);
    assert!(core0.tasks[0].alive);
    assert_eq!(core0.tasks[1].pid, 20);
    assert!(core0.tasks[1].alive);
    assert!(core0.next_hint.is_some());
}

#[test]
fn snapshot_runqueues_skips_empty_cores() {
    let _guard = sched_test_lock();
    sched::reset();
    sched::set_policy_core(0, Policy::RoundRobin);
    sched::set_policy_core(1, Policy::Weighted);
    sched::add_task_core(1, 1, 1).unwrap();

    let mut buf = [RunqueueCoreSnapshot::default(); MAX_CORES_SUPPORTED];
    let count = sched::snapshot_runqueues(&mut buf);
    assert!(count >= 2);
    // core1 should report Weighted policy even if core0 empty
    let core1 = buf.iter().find(|c| c.core == 1).expect("missing core1");
    assert_eq!(core1.policy, Policy::Weighted);
    assert_eq!(core1.active_len, 1);
    assert_eq!(core1.tasks[0].pid, 1);
}

#[test]
fn diff_logging_captures_add_and_mailbox() {
    let _guard = sched_test_lock();
    sched::reset();
    // drain any initial diffs produced by policy reset
    let mut tmp = [SchedDiffEntry::default(); SCHED_DIFF_MAX_BATCH];
    let _ = sched::drain_diff_entries(&mut tmp);

    sched::set_policy_core(0, Policy::RoundRobin);
    sched::add_task_core(0xABCD, 2, 0).unwrap();

    let mut buf = [SchedDiffEntry::default(); SCHED_DIFF_MAX_BATCH];
    let count = sched::drain_diff_entries(&mut buf);
    assert!(count >= 2, "expected at least add + mailbox events");

    let mut saw_add = false;
    let mut saw_mailbox = false;
    for entry in buf.iter().take(count) {
        match entry.kind {
            SchedDiffKind::Add if entry.pid == 0xABCD => saw_add = true,
            SchedDiffKind::Mailbox if entry.pid == 0xABCD => saw_mailbox = true,
            _ => {}
        }
    }

    assert!(saw_add, "missing add diff for pid 0xABCD");
    assert!(saw_mailbox, "missing mailbox diff for pid 0xABCD");
}
