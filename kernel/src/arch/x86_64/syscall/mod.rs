mod handlers;
pub mod table;

pub use handlers::{get_resume_context, handoff_debug_snapshot, init_syscall, init_syscall_ap};

pub(crate) use handlers::{
    HANDOFF_ARMED, HANDOFF_PARENT_PID, HANDOFF_PID, HANDOFF_RESUME_REQ, HANDOFF_TICKS,
    HANDOFF_WALL, HandoffLogKind, LAST_USER_PAGE_FAULT_ADDR, LAST_USER_PAGE_FAULT_CODE,
    LAST_USER_PAGE_FAULT_PID, SCHED_TICK_COUNT, USER_PAGE_FAULT_COUNT, WAIT_RESUME_ENTRY,
    WAIT_RESUME_SEQ_KERNEL, WAIT_RESUME_STACK, handoff_log_should_emit, request_quantum_expired,
    resume_parent_common,
};
