mod el0_abort_access;
mod root_mutation_request;
use root_mutation_request::RootMutationRequestV1;

include!("syscall/prelude_sched.rs");
include!("syscall/proc_stats.rs");
include!("syscall/stats_cap_iommu.rs");
include!("syscall/initial_image_readonly.rs");
#[cfg(kagiroi_linux_personality_active)]
include!("syscall/initial_image_file_range.rs");
include!("syscall/entry_resume_alloc_handoff.rs");
include!("syscall/wait_memcpy_reclaim.rs");
include!("syscall/namespace_storage.rs");
include!("syscall/mapping_lease.rs");
include!("syscall/execution_lifecycle.rs");
include!("syscall/initial_image_activation.rs");
include!("syscall/trap_entry.rs");
