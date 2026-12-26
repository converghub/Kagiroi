pub(crate) mod arch;
pub(crate) mod boot;
pub(crate) mod drivers;
pub(crate) mod gsp;
pub(crate) mod host;
pub(crate) mod log;
pub(crate) mod memory;
pub(crate) mod orchestrator;
#[cfg(feature = "kwasm-policy")]
pub(crate) mod policy;
pub(crate) mod runtime;
pub(crate) mod scanline;
pub(crate) mod session;
pub(crate) mod shell;
pub(crate) mod storage;
pub(crate) mod trace;
pub(crate) mod ui;
pub(crate) mod util;

pub(crate) const SHELL_TRACE_ENABLED: bool = false;

pub(crate) use host::{pty, syscall};
pub(crate) use log::{diagnostics_ring, log_mesh, logs, logsink, serial, stdout_ring};
pub(crate) use memory::heap;
pub(crate) use memoryos::{pager, reclaim, swap};
#[cfg(feature = "kwasm-policy")]
pub(crate) use policy::kwasm_policy;
pub(crate) use runtime::orch_executor;
#[cfg(feature = "task-permit-runner")]
pub(crate) use runtime::permit_driver;
pub(crate) use shell::fs as fs_shell;
pub(crate) use shell::once as shell_once;
pub(crate) use shell::utils as shell_utils;
pub(crate) use util::{ansi, fmt_utils, namespace_registry};

pub(crate) use orchestrator::gate as shell_gate;
pub(crate) use storage::{
    admin as storage_admin, bootstrap as storage_bootstrap, log as storage_log,
    queue_guard as storage_queue_guard, swaptest as storage_swaptest,
};

pub(crate) use runtime::tasks::*;
