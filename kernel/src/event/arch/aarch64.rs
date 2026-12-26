pub mod ring;

#[inline(always)]
pub fn notify_target(target_pid: u32) {
    if target_pid == 0 {
        return;
    }
    // The scheduler owns runnable placement. A notification for any core
    // must not replace an unrelated candidate already published on core 0.
    // Keep ready-bit publication and runnable publication in the same exact
    // PID lifetime. An EL1 waiter also receives the event after both stores.
    crate::sched::waitset::signal_and_publish(target_pid);
}
