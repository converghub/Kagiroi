pub mod arch;

#[cfg(target_arch = "aarch64")]
pub(crate) mod blocked_wait_dispatch_core;
pub(crate) mod bootstrap_initial_image;
pub mod config;
mod config_failure_observation;
#[cfg(target_arch = "aarch64")]
pub(crate) mod cpu_time_core;
pub(crate) mod creation_admission_phase;
#[cfg(target_arch = "aarch64")]
pub(crate) mod dispatch_wait_observation_core;
// A4.2 clone origin: capture, park and resume of a cloning parent over its
// copyable facts core. AArch64 only.
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod descriptor_wait;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod execution_clone_origin;
#[cfg(target_arch = "aarch64")]
pub(crate) mod execution_clone_origin_core;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod target_wait;
#[cfg(target_arch = "aarch64")]
pub(crate) mod timed_wait_dispatch_core;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) mod wait_request;
// Dynamic initial-image creation is an AArch64 mechanism. x86_64 deliberately
// exposes no creator/preoffer or syscall-632 authority; keep the model
// available to host tests without compiling a disconnected production copy.
#[cfg(target_arch = "aarch64")]
pub(crate) mod execution_creation;
pub(crate) mod execution_lifecycle;
pub(crate) mod execution_lifecycle_syscall;
#[cfg(target_arch = "aarch64")]
#[allow(
    dead_code,
    reason = "private generic gate mechanism is included by the sole production AArch64 adapter"
)]
mod execution_user_access_aarch64;
#[cfg(target_arch = "aarch64")]
#[allow(
    unused_imports,
    reason = "the AArch64 custody module exposes one typed surface; individual error and deferred-owner types are consumed incrementally by architecture adapters"
)]
pub(crate) use execution_user_access_aarch64::{
    PrepareExecutionUserAccessExclusiveErrorV1, PrepareExecutionUserReturnClaimErrorV1,
    PreparedExecutionUserAccessExclusivePairV1, PreparedExecutionUserAccessExclusiveV1,
    PreparedExecutionUserAccessReaderV1, PreparedExecutionUserAccessRootRegistrationV1,
    PreparedExecutionUserReturnClaimV1, PublishedExecutionUserAccessRootRegistrationV1,
    SharedCloneRoot, endpoint_unproject_capture_status,
    execution_user_return_claim_is_active_exact, prepare_execution_user_access_exclusive,
    prepare_execution_user_access_quiescent_exclusive,
    prepare_execution_user_access_quiescent_exclusive_pair,
    prepare_execution_user_access_quiescent_reader, prepare_execution_user_access_reader,
    prepare_execution_user_access_reader_detailed, prepare_execution_user_access_root_registration,
    prepare_execution_user_return_claim,
    prepare_unpublished_execution_user_access_root_registration_exact,
    release_execution_user_return_claim_on_entry, retire_shared_clone_member,
    unregister_execution_user_access_root,
};
pub mod execution_retirement;
pub mod execution_retirement_core;
#[cfg(all(target_arch = "aarch64", kagiroi_linux_personality_active))]
pub(crate) mod exit_fence;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod futex_queue;
pub mod handoff;
pub mod hint;
pub(crate) mod hint_core;
#[cfg(target_arch = "aarch64")]
pub(crate) mod notification_wake_core;
pub mod perf;
#[cfg(target_arch = "aarch64")]
pub(crate) mod preempt_event_core;
pub mod reservation;
#[cfg(target_arch = "aarch64")]
pub(crate) mod timer_wake_core;
pub mod waitset;

pub use arch::*;

#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod futex_operation;
