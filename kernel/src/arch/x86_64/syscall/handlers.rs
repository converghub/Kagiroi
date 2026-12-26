//! x86_64 syscall handlers (split by responsibility)
include!("handlers/prelude_io.rs");
include!("handlers/mmap_mapcaps.rs");
include!("handlers/process_handoff.rs");
include!("handlers/user_copy_dma.rs");
include!("handlers/linux_forward.rs");
include!("handlers/iommu_commit.rs");
include!("handlers/ptcommit_irq.rs");
include!("handlers/debug_entry.rs");
include!("handlers/resume_sched_memcpy.rs");
include!("handlers/wait_kill_alloc.rs");
include!("handlers/execution_lifecycle.rs");
