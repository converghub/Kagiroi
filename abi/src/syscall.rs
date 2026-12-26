// Linux common
pub const SYS_READ: usize = 0;
pub const SYS_WRITE: usize = 1;
pub const SYS_OPEN: usize = 2;
pub const SYS_CLOSE: usize = 3;
pub const SYS_STAT: usize = 4;
pub const SYS_FSTAT: usize = 5;
pub const SYS_LSTAT: usize = 6;
pub const SYS_POLL: usize = 7;
pub const SYS_LSEEK: usize = 8;
pub const SYS_MMAP: usize = 9;
pub const SYS_MPROTECT: usize = 10;
/// With a permission of [`SYS_MPROTECT`]: whole 2 MiB blocks of the caller's low
/// region get it for good (AArch64; read, read and execute, or read and write).
pub const PROT_SETTLED_V1: u32 = 1 << 31;
pub const SYS_MUNMAP: usize = 11;
pub const SYS_BRK: usize = 12;
pub const SYS_RT_SIGACTION: usize = 13;
pub const SYS_RT_SIGPROCMASK: usize = 14;
pub const SYS_RT_SIGRETURN: usize = 15;
pub const SYS_IOCTL: usize = 16;
pub const SYS_PREAD64: usize = 17;
pub const SYS_PWRITE64: usize = 18;
pub const SYS_READV: usize = 19;
pub const SYS_WRITEV: usize = 20;
pub const SYS_ACCESS: usize = 21;
pub const SYS_GETPID: usize = 39;
pub const SYS_EXIT: usize = 60;

// Exo custom from 500+
pub const SYS_GET_SCANCODE: usize = 500;
pub const SYS_EXO_REVOKE: usize = 501;
pub const SYS_EXO_CLAIM: usize = 502;
pub const SYS_EXO_GRANT: usize = 503;
pub const SYS_EXO_PAGE_MAP: usize = 504;
pub const SYS_EXO_SET_PGFAULT: usize = 505;
pub const SYS_EXO_BIND_IRQ: usize = 506;
pub const SYS_EXO_ABORT: usize = 507;

// 508 was the pre-transaction CreateEnv ABI and is intentionally unassigned.
// Initial-image creation starts at the typed dynamic/bootstrap contracts below.
pub const SYS_EXO_SET_ENTRY: usize = 509;
pub const SYS_EXO_YIELD_TO: usize = 510;
pub const SYS_EXO_WAIT: usize = 511;
/// Third argument to SYS_EXO_WAIT. A read-only observation never consumes the
/// completion owned by a waiter. It requires nonzero PID and nohang=1.
pub const EXO_WAIT_FLAG_OBSERVE_EXIT_V1: u64 = 1;
/// Subscribe the calling thread to the exact target, then take a completed
/// status when present. The reply is `waitset::ExitWaitReplyV1`.
pub const EXO_WAIT_FLAG_ARM_EXIT_V1: u64 = 2;
/// Withdraw the calling thread's registration after a wait is interrupted.
pub const EXO_WAIT_FLAG_DISARM_EXIT_V1: u64 = 4;
pub const fn exo_wait_flags_valid_v1(pid: u64, nohang: u64, flags: u64) -> bool {
    match flags {
        0 => pid == 0 || nohang != 0,
        EXO_WAIT_FLAG_OBSERVE_EXIT_V1
        | EXO_WAIT_FLAG_ARM_EXIT_V1
        | EXO_WAIT_FLAG_DISARM_EXIT_V1 => nohang == 1 && pid != 0 && pid <= u32::MAX as u64,
        _ => false,
    }
}
pub const SYS_EXO_SET_RESUME: usize = 512;
pub const SYS_EXO_MEMCPY: usize = 513;
pub const SYS_EXO_ALLOC_AND_MAP: usize = 514;
pub const SYS_REENABLE_IRQ1: usize = 515;
pub const SYS_EXO_RESET_RING: usize = 516;
pub const SYS_EXO_FORCE_REBIND_RING: usize = 517;
pub const SYS_EXO_BIND_STDOUT: usize = 518;
pub const SYS_ROUTE_SET: usize = 519;
pub const SYS_EXO_MAP_CAPS: usize = 520;
pub const SYS_DEBUG_PTE_QUERY: usize = 521;
pub const SYS_DEBUG_DMESG_DUMP: usize = 522;
pub const SYS_DEBUG_PHYS_DUMP: usize = 527;
pub const SYS_DEBUG_VECTOR_STATE: usize = 526;
// Experimental scheduler hint (Phase 7-2/8)
pub const SYS_SCHED_SET_NEXT: usize = 523;
pub const SYS_SCHED_PULL_NEXT: usize = 524;
pub const SYS_SCHED_FETCH_PREEMPTED: usize = 525;

// Structured logging sinks (phase-in replacement for SYS_ROUTE_SET)
// Register a log sink backed by a ring buffer at `ring_uva` with total length `len`.
// Legacy form: `(ring_uva, len, 0, 0)` returns a numeric sink id.
// Strict form: `(ring_uva, len, LogSinkCapabilityV1*, sizeof(...))` returns the
// sink id and writes a kernel-authenticated capability envelope.
pub const SYS_LOG_REGISTER_SINK: usize = 528;
// Bind current process stdout route to a registered sink id (0=Serial).
// Strict sinks require the optional capability pointer/length in args 2/3.
pub const SYS_LOG_BIND: usize = 529;
// Deprecated name for scheduler handoff.
// Semantics: bounded handoff to a target pid; caller continuation is scheduler-managed.
pub const SYS_EXO_RUN_FOR: usize = 530;
// New stable alias. Same syscall number during migration.
pub const SYS_EXO_SCHED_HANDOFF: usize = SYS_EXO_RUN_FOR;
pub const SYS_EXO_TELEMETRY: usize = 531;
pub const SYS_EXO_NAMESPACE_QUERY: usize = 532;
pub const SYS_CAP_QUERY: usize = 533;
// Register an exact contiguous inventory of resident type-0 page CapTokens
// and return a DMA-region capability. Arguments are (out, page_caps, count);
// raw PFNs are deliberately not accepted because ResId construction masks the
// 28-bit payload and cannot prove caller custody.
// 534's positional, unbound DMA input is retired. There is no compatibility
// decoder. Normal DMA uses the explicit binding-bearing V2 request below.
// Proposed port I/O pipeline (subject to stabilization)
pub const SYS_EXO_PORT_IN: usize = 535;
pub const SYS_EXO_PORT_OUT: usize = 536;
pub const SYS_EXO_PROC_STATS: usize = 537;
pub const SYS_EXO_BIND_IRQ2: usize = 538;
pub const SYS_EXO_SCHED_CONFIG_SET: usize = 545;
pub const SYS_EXO_SCHED_CONFIG_GET: usize = 546;
pub const SYS_EXO_SCHED_AFFINITY_SET: usize = 547;
pub const SYS_EXO_SCHED_AFFINITY_GET: usize = 548;
pub const SYS_STORAGE_IPC_SUBMIT: usize = 549;
pub const SYS_STORAGE_NAMESPACE_GRANT: usize = 550;
pub const SYS_STORAGE_DMA_ATTACH: usize = 551;
pub const SYS_STORAGE_QUEUE_DMA_INFO: usize = 552;
pub const SYS_STORAGE_COMPLETION_PUSH: usize = 553;
pub const SYS_STORAGE_COMPLETION_POLL: usize = 554;
pub const SYS_EXO_RECLAIM_POLL: usize = 555;
pub const SYS_EXO_RECLAIM_RELEASE: usize = 556;
pub const SYS_EXO_RECLAIM_STATUS: usize = 557;
pub const SYS_STORAGE_DMA_FETCH: usize = 558;
pub const SYS_STORAGE_DMA_COPY: usize = 559;
pub const SYS_STORAGE_DMA_REGIONS: usize = 560;
pub const SYS_STORAGE_GET_PID: usize = 561;
pub const SYS_STORAGE_WAIT_RESUME_SHARE: usize = 562;
pub const SYS_STORAGE_QUEUE_DEBUG_SLOT: usize = 563;
// EventTx (doorbell token bucket)
pub const SYS_EXO_EVENT_CREATE: usize = 572;
pub const SYS_EXO_EVENT_SIGNAL: usize = 573;
pub const SYS_EXO_EVENT_QUERY: usize = 574;

// Lease-based revocation (deadline upcall + typestate enforcement)
pub const SYS_EXO_LEASE_POLL: usize = 575;
pub const SYS_EXO_LEASE_ACK: usize = 576;
pub const SYS_EXO_LEASE_QUERY: usize = 577;

// Verified page-table update transactions (pt_commit / MapTx)
pub const SYS_EXO_PT_COMMIT: usize = 578;

// ordinance kernel commit(tx, cert) (v0: MapTx only)
pub const SYS_EXO_COMMIT: usize = 579;

// Lease stats snapshot (operational HUD)
pub const SYS_EXO_LEASE_STATS: usize = 580;
// ABI query (header + feature bits)
pub const SYS_EXO_ABI_QUERY: usize = 581;
// Cache maintenance for DMA-visible buffers
pub const SYS_EXO_CACHE_MAINT: usize = 582;
// WaitSet V1
pub const SYS_EXO_WAITSET_WAIT: usize = 583;
pub const SYS_EXO_WAITSET_CTL: usize = 584;
// Scheduling reservation V1
pub const SYS_SCHED_RESERVATION_CREATE: usize = 585;
pub const SYS_SCHED_RESERVATION_UPDATE: usize = 586;
pub const SYS_SCHED_RESERVATION_ATTACH: usize = 587;
pub const SYS_SCHED_RESERVATION_STATS: usize = 588;
// IRQ affinity
pub const SYS_EXO_IRQ_AFFINITY_SET: usize = 589;
pub const SYS_EXO_IRQ_AFFINITY_GET: usize = 590;
// Pgfault upcall v1
pub const SYS_EXO_SET_PGFAULT_V1: usize = 591;
/// Ends a page-fault upcall. With no arguments the process goes on at the
/// access that faulted. `(pc, sp, x0)` goes on there instead, for a process
/// that gives up what it was doing (AArch64).
pub const SYS_EXO_PGFAULT_RETURN: usize = 592;
pub const SYS_EXO_KILL: usize = 593;
// Feed bytes into Linux-compat stdin queue for target pid
pub const SYS_EXO_LINUX_STDIN_FEED: usize = 594;
// Linux personality forwarding control (Phase 1)
pub const SYS_EXO_LINUX_FWD_CFG: usize = 595;
pub const SYS_EXO_LINUX_FWD_BIND: usize = 596;
// 597 and 598 are unassigned: the forwarded call's receive and response were
// retired with the Kernel's forwarding (stage 5c-4) and their numbers with no
// caller left (stage D). They return ENOSYS.
// 599 is unassigned: the moment-scoped Kernel trace window was retired with the
// Kernel DBus/Wayland diagnostics (stage B0). It returns ENOSYS.
// 600 through 602 are unassigned. The process-image broker transport retired
// when exec moved to the caller's libOS. They return ENOSYS.
// Explicit Linux personality enrollment for a target process after a libOS
// Linux ELF loader has built the Linux initial stack. This is mechanism only:
// it records typed personality metadata and does not perform policy.
pub const SYS_EXO_LINUX_PROC_IMAGE_ENROLL: usize = 603;
// Read an immutable boot archive member, or read a bound inline boot file.
// See `abi::rootfs` for the register forms.
pub const SYS_EXO_ROOTFS_READ_AT: usize = 604;
// PinnedMappingLeaseV1 ABI reservation. M0 returns ENOSYS on every arch.
pub const SYS_EXO_MAPPING_LEASE_BIND: usize = 605;
// Creator-owned, one-shot rollback of an uncommitted environment creation.
// Ordinary kill policy remains unchanged; the dedicated abort capability is
// delivered atomically by the current V3 or epoch-delivered bootstrap create.
pub const SYS_EXO_ABORT_ENV: usize = 606;
// 607 is intentionally unassigned. The unkeyed legacy create route was
// removed; reserved bootstrap creation is exclusively syscall 623/622.
pub const SYS_EXO_COMMIT_ENV: usize = 608;
// Non-destructive, versioned scheduler preemption-event protocol. QUERY writes
// `SchedPreemptEventV1`; ACK consumes only the exact published identity.
pub const SYS_SCHED_PREEMPT_EVENT_QUERY: usize = 609;
pub const SYS_SCHED_PREEMPT_EVENT_ACK: usize = 610;
// Reserved after retirement of the unused Linux terminal transports.
// These syscall numbers return ENOSYS.
pub const SYS_EXO_LINUX_TERMINAL_COMPLETION_DEQUEUE: usize = 611;
pub const SYS_EXO_LINUX_TERMINAL_COMPLETION_ACK: usize = 612;
pub const SYS_EXO_LINUX_TERMINAL_ARM_RESERVATION_DEQUEUE: usize = 613;
pub const SYS_EXO_LINUX_TERMINAL_ARM_SUBMIT: usize = 614;
pub const SYS_EXO_LINUX_TERMINAL_ORIGIN_DEQUEUE: usize = 615;
pub const SYS_EXO_LINUX_TERMINAL_ORIGIN_SUBMIT: usize = 616;
// Dynamic initial-image creation with a libOS-supplied, policy-free
// execution-creation registration commitment. The Kernel fills the target
// identity and returns the exact bound ExecutionCreationBindingV1.
pub const SYS_EXO_CREATE_ENV_V3: usize = 617;
// One-shot declaration that libOS-side resource and initial-image preparation
// is complete. The Kernel revalidates its retained exact creation registry;
// the syscall does not carry or recreate authority from a copyable binding.
pub const SYS_EXO_INITIAL_IMAGE_PREPARED: usize = 618;
// Mint or rotate the caller's exact generation-bound spawn endpoint lease.
// The endpoint resource is Kernel-reserved and cannot be obtained through
// generic claim/grant paths.
pub const SYS_EXO_SPAWN_ENDPOINT_BIND: usize = 619;
// Consume exact creator abort custody into a permanently closed quarantine.
// This is the non-teardown Drop closure for an uncommitted initial image.
pub const SYS_EXO_INITIAL_IMAGE_QUARANTINE: usize = 620;
// Request-keyed closure for a V3 create whose result copyout could not be
// validated by libOS. The Kernel ignores the result buffer and reconciles the
// raw returned full PID plus original request against retained custody before
// returning a TargetAbsent receipt.
pub const SYS_EXO_CREATE_ENV_V3_RECONCILE: usize = 621;
// Epoch-keyed reserved/bootstrap TargetAbsent reconciliation. It accepts only
// the trusted expected reserved PID and raw epoch returned by syscall 623;
// the unvalidated result envelope is never an authority input.
pub const SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE: usize = 622;
// Reserved/bootstrap creation with one 80-byte, epoch-bound delivery envelope
// and one exact BootstrapInitialImageAdmissionV1. The positive raw return is
// the exact nonzero bootstrap seal generation, not a PID. No namespace flag,
// implicit holder, or unkeyed compatibility route exists.
pub const SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE: usize = 623;
// Replay only an already-produced abort TargetAbsent receipt selected by the
// exact generation-bound EnvAbortCapabilityV1. This path cannot execute abort,
// quarantine, or any target transition.
pub const SYS_EXO_ABORT_ENV_RECONCILE: usize = 624;
// ABI minor 0x0012 activates the exact execution-lifecycle surface on both
// production architectures. The wire contracts are versioned structures;
// scalar and compatibility parsers are not part of this ABI.
pub const SYS_EXO_EXECUTION_LIFECYCLE_BIND: usize = 625;
pub const SYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT: usize = 626;
pub const SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE: usize = 627;
pub const SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK: usize = 628;
pub const SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE: usize = 629;
pub const SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK: usize = 630;
/// ABI minor 0x0012 activates policy-free local-projection correlation on both
/// production architectures.
pub const SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY: usize = 631;
/// ABI minor `0x0012` activates the admission-bound local initial-image commit
/// on AArch64. x86_64 permanently returns ENOSYS because that architecture has
/// no dynamic initial-image creation domain.
pub const SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE: usize = 632;
// 633 remains intentionally unassigned as the D1 fail-closed reservation.
/// AArch64-only, policy-free ownership of the physical UART RX drain. The
/// caller identity is derived by the Kernel; user space supplies only an
/// operation, an opaque lease token, and (for READ) one bounded output slice.
pub const SYS_EXO_OPAQUE_UART_RX_LEASE_V1: usize = 634;

pub const OPAQUE_UART_RX_LEASE_V1_OP_ACQUIRE: u64 = 1;
pub const OPAQUE_UART_RX_LEASE_V1_OP_READ: u64 = 2;
pub const OPAQUE_UART_RX_LEASE_V1_OP_RELEASE: u64 = 3;
pub const OPAQUE_UART_RX_LEASE_V1_MAX_READ_LEN: usize = 4096;
/// AArch64-only, policy-free publication/revocation of one bounded private
/// in-memory Linux-compatibility file. The request is the fixed wire type in
/// `abi::linux_compat_ephemeral`; the kernel derives the exact caller identity.
pub const SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1: usize = 635;

/// AArch64-only unmapped, zeroed, contiguous RAM allocation. x0 is the page
/// count (1..=4096); x1 is an exact `UnmappedRamModeV1` value. Mode 0 retains
/// transferable R|W|M|T|S|D tokens. Mode 1 publishes R|W|M|S|D tokens for
/// delegation without ownership transfer, and requires the advertised
/// EXO_ABI_FEATURE_SHARED_UNMAPPED_RAM_V1 feature before calling. Mode 2 publishes
/// R|W|S|D data tokens, requiring EXO_ABI_FEATURE_SHARED_DATA_RAM_V1. Callers must
/// check the exact mode feature; the base allocator feature is insufficient.
/// Success returns the first RAM ResId in x0, after the entire batch is resident
/// in the caller's CapTable. Tokens are observable through SYS_EXO_CLAIM;
/// the returned number is not authority.
/// T permits exact ownership transfer through SYS_EXO_GRANT, including the
/// allocator backing. DMA registration still requires the recipient to own RAM.
/// EINVAL rejects an invalid count or mode, ESRCH a missing caller, and EBUSY a failed
/// preparation. Failures publish no member of the batch. No user pointer,
/// target PID, mapping, executable right, or service policy is accepted.
pub const SYS_EXO_ALLOC_UNMAPPED_RAM_V1: usize = 636;
/// Exact IOMMU resource control. x0=request UVA, x1=reply UVA; see iommu_control.
pub const SYS_EXO_IOMMU_CONTROL_V2: usize = 637;
/// x0=operation, x1=request pointer (QUERY: generation selector), x2=QUERY output.
/// PROJECT/UNPROJECT require x2=0 and return status only.
pub const SYS_EXO_ENDPOINT_MMIO_V1: usize = 638;
/// AArch64-only exact binding-owned contiguous RAM mapping. x0=MapRunRequestV2
/// UVA, x1=MapRunReplyV2(104bytes) UVA. Ordinary DMA publication stays gated.
pub const SYS_EXO_IOMMU_MAP_RUN_V2: usize = 639;
/// AArch64 diagnostic-only exact-resource probe. x0=Request(104 bytes) UVA,
/// V2 x1=Observation(176 bytes) for OBSERVE or FaultAuditV2(2432 bytes) for AUDIT;
/// x2=0. Expected fault count is explicit and frozen at PREPARE. V1 is rejected.
/// This never publishes ordinary DMA or host workload admission authority.
pub const SYS_EXO_IOMMU_PROBE_V2: usize = 640;
/// Versioned explicit-binding DMA input; no activation authority is implied.
pub const SYS_EXO_REGISTER_DMA_V2: usize = 641;
/// Exact ENV_ROOT-bound IOMMU binding holder delegation/revoke.
pub const SYS_EXO_IOMMU_BINDING_DELEGATION_V2: usize = 642;
/// AArch64-only rights-reduced EventTx projection. Preview returns data only.
pub const SYS_EXO_EVENTTX_PROJECTION_V1: usize = 643;
/// Exact authenticated local read capability, CAP/RES lifetime and EventTx counters.
pub const SYS_EXO_EVENTTX_OBSERVE_V1: usize = 644;
/// Root-bound candidate preparation/abort data; never DMA activation authority.
pub const SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2: usize = 645;
/// Root/nonce/Binding-scoped bootstrap mapping, never normal DMA activation.
pub const SYS_EXO_IOMMU_ACTIVATION_MAPPING_V2: usize = 646;
/// Exact normal candidate device/fence custody; no BME ARM operation.
pub const SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2: usize = 647;
/// Current target active DMA Cap selects exact normal endpoint BME lifetime.
/// x0=Request UVA, x1=Observation88 UVA, x2=0; AArch64 only.
pub const SYS_EXO_ENDPOINT_DMA_V1: usize = 648;
/// Exact currently bound PCI IRQ cap, line rearm/retirement/observation.
/// AArch64 only: x86_64 has no handler (generic ENOSYS).
pub const SYS_EXO_PCI_IRQ_CONTROL_V1: usize = 649;
/// Source-authenticated RAM R-only preview / exact Creating BootInfo publication.
/// AArch64 only: x86_64 has no handler (generic ENOSYS).
pub const SYS_EXO_INITIAL_IMAGE_READONLY_CAP_V1: usize = 650;
/// ENV_ROOT(S)-bound initial runnable-source publication after actual creator ACK.
/// Request72/Receipt80, x4=x5=0; AArch64 only, no dispatch/CPU guarantee.
pub const SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1: usize = 651;
/// Request-owned unpublished image preparation and exact same-PID exchange.
/// x0=operation, x1=RawInputDeliveryV2 UVA (0 for receive), x2=byte buffer,
/// x3=exact length, x4/x5=operation scalars. No PID/digest mints authority.
pub const SYS_EXO_IMAGE_REPLACEMENT_V1: usize = 652;
/// Read-only boot storage facts, AArch64 only. Query zero accepts a global path.
/// PUBLIC_COMPONENT_QUERY_V2 accepts a single name and a versioned directory coordinate.
pub const SYS_EXO_ROOTFS_METADATA_V1: usize = 653;
/// Bounded exchange with the bound LinuxCompat endpoint for an explicitly attached private workspace.
pub const SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1: usize = 654;
/// Lend a contiguous prefix of the caller's readable shared mapping to a bound device.
pub const SYS_EXO_LEND_SHARED_DMA_READ_V1: usize = 655;
/// AArch64 only. Immutable whole seconds from physical counter zero to the boot wall clock.
/// All six arguments must be zero. x86_64 leaves this slot unassigned.
pub const SYS_EXO_BOOT_WALLCLOCK_BASE_V1: usize = 656;
/// AArch64 only. Power off or restart the machine. x0=operation, x1..x5=0.
/// Only OrchestratorOS (a reserved PID), live in its published generation, is
/// admitted (EPERM otherwise); the Kernel derives that identity itself. It
/// returns only on refusal. x86_64 leaves this slot unassigned.
pub const SYS_EXO_MACHINE_POWER_V1: usize = 657;
/// AArch64 Linux personality: enroll a fresh user image with nonzero UID/GID.
pub const SYS_EXO_LINUX_INITIAL_USER_V1: usize = 658;
/// Nominate one Unix stream endpoint owned by an exact published service
/// during preactivation of an enrolled Linux user image.
pub const SYS_EXO_LINUX_INITIAL_SERVICE_V1: usize = 659;
/// Dedicated opaque report transfer for the boot-selected fixed DisplayOS FIDO diagnostic.
pub const SYS_EXO_FIDO_DIAGNOSTIC_V1: usize = 660;
/// Fill the calling task's writable buffer with fresh cryptographic bytes.
pub const SYS_EXO_RANDOM_BYTES_V1: usize = 661;
/// Offer, notify or withdraw capability-backed producer pages to an exact pending endpoint.
/// Stage B4-4: the Kernel no longer serves it (ENOSYS); the number stays
/// declared until NetworkOS's native stream offers are removed.
pub const SYS_EXO_STREAM_REGION_V1: usize = 662;
/// Pin a catalog member's immutable bytes into the caller's Creating image.
/// x0 is the Root capability pointer, x1 the one-based member, x2 zero and
/// x3 the `abi::rootfs::InitialImageFileRangeV1` pointer.
pub const SYS_EXO_INITIAL_IMAGE_FILE_RANGE_V1: usize = 663;
/// Experimental native call scope of the caller: x0=operation, x1=classes.
/// Only narrowing and query exist (`abi::native_scope`). AArch64 only.
pub const SYS_EXO_NATIVE_SCOPE_V1: usize = 664;
/// Experimental SVC redirect to a handler in the same execution: x0=operation
/// (`abi::svc_redirect`). Native numbers are never redirected. AArch64 only.
pub const SYS_EXO_SVC_REDIRECT_V1: usize = 665;
/// Experimental compatibility connection, bound-server side: x0=operation
/// (`abi::compat_connection`). Only the bound LinuxCompat server. AArch64 only.
pub const SYS_EXO_COMPAT_CONNECTION_SERVICE_V1: usize = 666;
/// Experimental compatibility connection, the caller's own connection:
/// x0=operation (`abi::compat_connection`). AArch64 only.
pub const SYS_EXO_COMPAT_CONNECTION_SELF_V1: usize = 667;
/// Experimental read-only index of the public boot filesystem, the caller's
/// own map and opens of its entries: x0=operation (`abi::boot_view`). A
/// caller with restricted credentials, no Linux syscall filter and no changed
/// root only. AArch64 only.
pub const SYS_EXO_BOOT_VIEW_V1: usize = 668;
/// Experimental poll arming of the caller's own descriptors: x0=operation
/// (`abi::poll_arm`). The calling thread only; a filtered caller is refused.
/// AArch64 only.
pub const SYS_EXO_POLL_ARM_V1: usize = 669;
/// Experimental signal upcall of the calling thread: x0=operation
/// (`abi::signal_upcall`). The calling thread only. AArch64 only.
pub const SYS_EXO_SIGNAL_V1: usize = 670;
/// Experimental child exit records of the calling thread group: x0=operation
/// (`abi::child_exit`). The caller's own children only. AArch64 only. 671 is
/// reserved for stage B5-1.
pub const SYS_EXO_CHILD_EXIT_V1: usize = 672;
/// Experimental changes of the forwarded FIDO device for a Linux libOS:
/// x0=operation (`abi::fido_device`; stage B7-4 adds the device events,
/// stage B7-3 its reports). The caller's own table and its FIDO grant only.
/// AArch64 only.
pub const SYS_EXO_FIDO_DEVICE_V1: usize = 673;
/// Experimental own-process facts for the libOS's `/proc/self` and the
/// read-only descriptors it answers with: x0=operation (`abi::proc_self`).
/// The calling process only. AArch64 only.
pub const SYS_EXO_PROC_SELF_V1: usize = 674;
/// Read-only facts of the caller's own resources (stage C1b,
/// `abi::self_resource_facts`): x0 = output address, x1 =
/// `SELF_RESOURCE_FACTS_BYTES_V1`, x2..x5 = 0. Writes one
/// `SelfResourceFactsV1`; changes nothing and conveys no authority. A
/// personality formats the facts (Linux: sched_getaffinity, sysinfo, the
/// wall and CPU-time clocks, getrusage) in its own libOS. AArch64 only.
pub const SYS_EXO_SELF_RESOURCE_FACTS_V1: usize = 675;
/// Channels (stage U-0, `abi::channel`): x0 = operation. Each operation
/// acts on an end of the caller's own table, or creates one in it. The
/// Kernel never sleeps in it. AArch64 only.
pub const SYS_EXO_CHANNEL_V1: usize = 676;
// 677 is unassigned: it moved services between protection domains in a trial
// that never ran in a product Kernel. Do not reuse the number.
/// Newer code for the running Kernel (`abi::kernel_code`): x0 = operation.
/// Only DisplayOS may call it, and only code signed with the key this start
/// was given is taken. AArch64 development desktops only.
pub const SYS_EXO_KERNEL_CODE_V1: usize = 678;
pub const RANDOM_BYTES_MAX_V1: usize = 32;
pub fn random_bytes_len_v1(len: usize, reserved: [usize; 4]) -> Option<usize> {
    ((1..=RANDOM_BYTES_MAX_V1).contains(&len) && reserved == [0; 4]).then_some(len)
}
pub const MACHINE_POWER_OP_OFF_V1: u64 = 1;
pub const MACHINE_POWER_OP_RESTART_V1: u64 = 2;
/// One allocator call: 128 MiB. A 3840x2160 framebuffer is 8,100 pages, and
/// the GPU renderer's single DMA region holds it three times over (scanout
/// staging and two draw buffers) beside its textures and control ring.
pub const EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1: usize = 32_768;
pub const EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1: u32 =
    (1 << 0) | (1 << 1) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum UnmappedRamModeV1 {
    Transferable = 0,
    Shared = 1,
    SharedData = 2,
}

impl UnmappedRamModeV1 {
    pub const fn from_raw(raw: u64) -> Option<Self> {
        match raw {
            0 => Some(Self::Transferable),
            1 => Some(Self::Shared),
            2 => Some(Self::SharedData),
            _ => None,
        }
    }

    pub const fn rights(self) -> u32 {
        match self {
            Self::Transferable => EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1,
            Self::Shared => EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1 & !(1 << 4),
            Self::SharedData => EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1 & !((1 << 3) | (1 << 4)),
        }
    }
}

pub const MAX_SYSCALL_NR: usize = SYS_EXO_KERNEL_CODE_V1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_has_one_meaning_and_retired_numbers_stay_unused() {
        // Read all declarations, including new ones. Ignore layout and line
        // comments, but never silently skip an expression we cannot parse.
        let code: std::string::String = include_str!("syscall.rs")
            .lines()
            .flat_map(|line| line.split("//").next().unwrap().split_whitespace())
            .collect();
        let mut assigned = [None; MAX_SYSCALL_NR + 1];
        for declaration in code.split(concat!("pubconst", "SYS_")).skip(1) {
            let (name, value) = declaration
                .split_once(';')
                .unwrap()
                .0
                .split_once(":usize=")
                .unwrap();
            if name == "EXO_SCHED_HANDOFF" {
                assert_eq!(value, "SYS_EXO_RUN_FOR");
                continue;
            }
            let number = value
                .parse::<usize>()
                .unwrap_or_else(|_| panic!("{name} = {value}"));
            assert!(number <= MAX_SYSCALL_NR, "{name}");
            if let Some(other) = assigned[number].replace(name) {
                panic!("{name} and {other} both use {number}");
            }
        }
        assert_eq!(SYS_EXO_SCHED_HANDOFF, SYS_EXO_RUN_FOR);
        assert_eq!(assigned[SYS_EXO_RUN_FOR], Some("EXO_RUN_FOR"));
        assert!(assigned.iter().flatten().count() >= 177);

        // A retired number must not be reassigned to an unrelated call.
        for retired in [508, 534, 597, 598, 599, 600, 601, 602, 607, 633, 671, 677] {
            assert_eq!(assigned[retired], None, "{retired}");
        }
        // These six names remain reserved in the ABI after retirement.
        assert_eq!(
            [
                SYS_EXO_LINUX_TERMINAL_COMPLETION_DEQUEUE,
                SYS_EXO_LINUX_TERMINAL_COMPLETION_ACK,
                SYS_EXO_LINUX_TERMINAL_ARM_RESERVATION_DEQUEUE,
                SYS_EXO_LINUX_TERMINAL_ARM_SUBMIT,
                SYS_EXO_LINUX_TERMINAL_ORIGIN_DEQUEUE,
                SYS_EXO_LINUX_TERMINAL_ORIGIN_SUBMIT,
            ],
            [611, 612, 613, 614, 615, 616]
        );
    }

    #[test]
    fn native_random_request_is_bounded_and_reserves_future_arguments() {
        assert_eq!(random_bytes_len_v1(0, [0; 4]), None);
        assert_eq!(random_bytes_len_v1(1, [0; 4]), Some(1));
        assert_eq!(random_bytes_len_v1(16, [0; 4]), Some(16));
        assert_eq!(
            random_bytes_len_v1(RANDOM_BYTES_MAX_V1, [0; 4]),
            Some(RANDOM_BYTES_MAX_V1)
        );
        assert_eq!(random_bytes_len_v1(RANDOM_BYTES_MAX_V1 + 1, [0; 4]), None);
        assert_eq!(random_bytes_len_v1(16, [0, 1, 0, 0]), None);
    }

    #[test]
    fn shared_ram_mode_rejects_unknown_full_width_values_and_never_adds_authority() {
        use crate::capability::Rights;
        assert_eq!(
            UnmappedRamModeV1::from_raw(0),
            Some(UnmappedRamModeV1::Transferable)
        );
        assert_eq!(
            UnmappedRamModeV1::from_raw(1),
            Some(UnmappedRamModeV1::Shared)
        );
        assert_eq!(
            UnmappedRamModeV1::from_raw(2),
            Some(UnmappedRamModeV1::SharedData)
        );
        assert_eq!(
            UnmappedRamModeV1::SharedData.rights(),
            (Rights::R | Rights::W | Rights::S | Rights::D).bits()
        );
        assert_eq!(
            UnmappedRamModeV1::SharedData.rights() & (Rights::M | Rights::T | Rights::X).bits(),
            0
        );
        for raw in [3, 1 << 16, 1 << 32, (1 << 32) | 1, (1 << 32) | 2, u64::MAX] {
            assert_eq!(UnmappedRamModeV1::from_raw(raw), None);
        }
        assert_eq!(
            UnmappedRamModeV1::Shared.rights(),
            (Rights::R | Rights::W | Rights::M | Rights::S | Rights::D).bits()
        );
        assert_eq!(
            UnmappedRamModeV1::Transferable.rights(),
            EXO_ALLOC_UNMAPPED_RAM_RIGHTS_V1
        );
    }
}

#[cfg(test)]
mod wait_observe_tests {
    use super::*;
    #[test]
    fn completion_observe_flags_reject_unknown_blocking_and_cooperative_requests() {
        let pid = (1 << crate::proc::PID_INDEX_BITS_V1) | 7;
        assert!(exo_wait_flags_valid_v1(
            pid,
            1,
            EXO_WAIT_FLAG_OBSERVE_EXIT_V1
        ));
        assert!(!exo_wait_flags_valid_v1(pid, 0, 0));
        assert!(exo_wait_flags_valid_v1(pid, 1, EXO_WAIT_FLAG_ARM_EXIT_V1));
        assert!(exo_wait_flags_valid_v1(
            pid,
            1,
            EXO_WAIT_FLAG_DISARM_EXIT_V1
        ));
        assert!(exo_wait_flags_valid_v1(0, 0, 0));
        for (pid, nohang, flags) in [
            (0, 1, 1),
            (pid, 0, 1),
            (pid, 2, 1),
            (pid, 0, EXO_WAIT_FLAG_ARM_EXIT_V1),
            (pid, 0, EXO_WAIT_FLAG_DISARM_EXIT_V1),
            (pid, 1, 3),
            (u64::MAX, 1, 1),
        ] {
            assert!(!exo_wait_flags_valid_v1(pid, nohang, flags));
        }
        assert_ne!(
            crate::version::EXO_ABI_FEATURES_AARCH64_V1
                & crate::version::EXO_ABI_FEATURE_WAIT_OBSERVE_V1,
            0
        );
        assert_ne!(
            crate::version::EXO_ABI_FEATURES_X86_64_V1
                & crate::version::EXO_ABI_FEATURE_WAIT_OBSERVE_V1,
            0
        );
        assert_eq!(
            crate::version::EXO_ABI_FEATURES_COMMON_V1
                & crate::version::EXO_ABI_FEATURE_WAIT_OBSERVE_V1,
            0
        );
    }
}
