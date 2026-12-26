pub mod ring;

pub fn current_core_id() -> usize {
    crate::arch::x86_64::cpu::current_core_id()
}

#[inline(always)]
pub fn notify_target(target_pid: u32) {
    if target_pid == 0 {
        return;
    }
    crate::sched::waitset::signal(target_pid, abi::waitset::WAITSET_IPC_STOR);
    let core = current_core_id();
    let _ = crate::sched::hint::set_next(core, target_pid);
    crate::sched::request_resched(core, "doorbell");
}
