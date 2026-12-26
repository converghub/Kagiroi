use super::handlers::*;
use lazy_static::lazy_static;

/// システムコール番号定義（共有ABIから再輸出）
pub mod syscall_nr {
    pub use abi::syscall::*;
}

/// システムコールハンドラの型定義
type SyscallFn = fn(usize, usize, usize, usize, usize, usize) -> usize;

/// Linux 互換エラーコード: システムコール未実装 (-ENOSYS)
const ENOSYS: isize = 38;
const SYSCALL_TABLE_LEN: usize = syscall_nr::MAX_SYSCALL_NR + 1;

#[inline(always)]
fn sys_enosys(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    (-ENOSYS) as usize
}

macro_rules! syscall_table {
    ($len:expr, $($idx:expr => $handler:expr),* $(,)?) => {{
        let mut table: [Option<SyscallFn>; $len] = [None; $len];
        $(
            table[$idx] = Some($handler as SyscallFn);
        )*
        table
    }};
}

// システムコールテーブル
lazy_static! {
    pub(crate) static ref SYSCALL_TABLE: [Option<SyscallFn>; SYSCALL_TABLE_LEN] = syscall_table!(
        SYSCALL_TABLE_LEN,
        syscall_nr::SYS_READ => sys_read,
        syscall_nr::SYS_READV => sys_read,
        syscall_nr::SYS_WRITE => sys_write,
        syscall_nr::SYS_WRITEV => sys_write,
        syscall_nr::SYS_MMAP => sys_mmap,
        syscall_nr::SYS_MUNMAP => sys_munmap,
        syscall_nr::SYS_BRK => sys_brk_syscall,
        syscall_nr::SYS_EXIT => sys_exit,
        syscall_nr::SYS_GETPID => sys_getpid,
        syscall_nr::SYS_EXO_RANDOM_BYTES_V1 => sys_exo_random_bytes_v1,
        syscall_nr::SYS_GET_SCANCODE => sys_get_scancode,
        syscall_nr::SYS_EXO_REVOKE => sys_exo_revoke,
        syscall_nr::SYS_EXO_CLAIM => sys_exo_claim,
        syscall_nr::SYS_EXO_GRANT => sys_exo_grant,
        syscall_nr::SYS_EXO_PAGE_MAP => sys_exo_page_map2,
        syscall_nr::SYS_EXO_SET_PGFAULT => sys_exo_set_pgfault,
        // Legacy user-UVA EventRing custody is intentionally retired. BIND_IRQ2
        // is the sole owned-page IRQ delivery route.
        syscall_nr::SYS_EXO_BIND_IRQ => sys_enosys,
        syscall_nr::SYS_EXO_BIND_IRQ2 => sys_exo_bind_irq2,
        syscall_nr::SYS_EXO_ABORT => sys_exo_abort,
        // ---- Minimal process/env syscalls ----
        syscall_nr::SYS_EXO_SET_ENTRY => sys_exo_set_entry,
        syscall_nr::SYS_EXO_YIELD_TO => sys_exo_yield_to,
        syscall_nr::SYS_EXO_WAIT => sys_exo_wait,
        syscall_nr::SYS_EXO_SET_RESUME => sys_exo_set_resume,
        syscall_nr::SYS_EXO_MEMCPY => sys_enosys,
        syscall_nr::SYS_EXO_ALLOC_AND_MAP => sys_exo_alloc_and_map,
        syscall_nr::SYS_EXO_REGISTER_DMA_V2 => sys_exo_register_dma,
        syscall_nr::SYS_EXO_IOMMU_BINDING_DELEGATION_V2 => sys_enosys,
        syscall_nr::SYS_EXO_EVENTTX_PROJECTION_V1 => sys_enosys,
        syscall_nr::SYS_EXO_EVENTTX_OBSERVE_V1 => sys_exo_eventtx_observe_v1,
        syscall_nr::SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2 => sys_enosys,
        syscall_nr::SYS_EXO_IOMMU_ACTIVATION_MAPPING_V2 => sys_enosys,
        syscall_nr::SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2 => sys_enosys,
        syscall_nr::SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1 => sys_enosys,
        534 => sys_enosys, // retired unbound DMA input; no V2 forwarding
        syscall_nr::SYS_REENABLE_IRQ1 => sys_reenable_irq1,
        syscall_nr::SYS_EXO_RESET_RING => sys_exo_reset_ring,
        syscall_nr::SYS_EXO_FORCE_REBIND_RING => sys_exo_force_rebind_ring,
        syscall_nr::SYS_EXO_BIND_STDOUT => sys_exo_bind_stdout,
        syscall_nr::SYS_ROUTE_SET => sys_route_set,
        // extended syscalls beyond 519
        syscall_nr::SYS_EXO_MAP_CAPS => sys_exo_map_caps2,
        syscall_nr::SYS_DEBUG_PTE_QUERY => sys_enosys,
        syscall_nr::SYS_DEBUG_DMESG_DUMP => sys_enosys,
        syscall_nr::SYS_DEBUG_PHYS_DUMP => sys_enosys,
        syscall_nr::SYS_DEBUG_VECTOR_STATE => sys_enosys,
        syscall_nr::SYS_SCHED_SET_NEXT => sys_enosys,
        syscall_nr::SYS_SCHED_PULL_NEXT => sys_sched_pull_next,
        syscall_nr::SYS_SCHED_FETCH_PREEMPTED => sys_sched_fetch_preempted,
        syscall_nr::SYS_SCHED_PREEMPT_EVENT_QUERY => sys_enosys,
        syscall_nr::SYS_SCHED_PREEMPT_EVENT_ACK => sys_enosys,
        // logging sinks
        syscall_nr::SYS_LOG_REGISTER_SINK => sys_log_register_sink,
        syscall_nr::SYS_LOG_BIND => sys_log_bind,
        syscall_nr::SYS_EXO_PORT_IN => sys_exo_port_in,
        syscall_nr::SYS_EXO_PORT_OUT => sys_exo_port_out,
        syscall_nr::SYS_EXO_PROC_STATS => sys_exo_proc_stats,
        // Phase 2 (surfv2) placeholders: return -ENOSYS for now
        abi::surfv2::SYS_MEMOBJ_CREATE => sys_enosys,
        abi::surfv2::SYS_MEMOBJ_IMPORT => sys_enosys,
        abi::surfv2::SYS_MEMOBJ_MAP => sys_enosys,
        abi::surfv2::SYS_MEMOBJ_UNMAP => sys_enosys,
        abi::surfv2::SYS_MEMOBJ_RELEASE => sys_enosys,
        syscall_nr::SYS_EXO_SCHED_CONFIG_SET => sys_exo_sched_config_set,
        syscall_nr::SYS_EXO_SCHED_CONFIG_GET => sys_exo_sched_config_get,
        syscall_nr::SYS_EXO_SCHED_AFFINITY_SET => sys_exo_sched_affinity_set,
        syscall_nr::SYS_EXO_SCHED_AFFINITY_GET => sys_exo_sched_affinity_get,
        syscall_nr::SYS_EXO_SCHED_HANDOFF => sys_exo_sched_handoff,
        syscall_nr::SYS_EXO_TELEMETRY => sys_exo_telemetry,
        syscall_nr::SYS_EXO_NAMESPACE_QUERY => sys_exo_namespace_query,
        syscall_nr::SYS_CAP_QUERY => sys_cap_query,
        syscall_nr::SYS_STORAGE_NAMESPACE_GRANT => sys_storage_namespace_grant,
        // Phase 1.5-5: legacy kernel-managed storage IPC queue is removed.
        syscall_nr::SYS_STORAGE_IPC_SUBMIT => sys_enosys,
        syscall_nr::SYS_STORAGE_DMA_ATTACH => sys_storage_dma_attach,
        syscall_nr::SYS_STORAGE_QUEUE_DMA_INFO => sys_enosys,
        syscall_nr::SYS_STORAGE_QUEUE_DEBUG_SLOT => sys_enosys,
        syscall_nr::SYS_STORAGE_DMA_FETCH => sys_enosys,
        syscall_nr::SYS_STORAGE_DMA_COPY => sys_enosys,
        syscall_nr::SYS_STORAGE_DMA_REGIONS => sys_enosys,
        syscall_nr::SYS_STORAGE_GET_PID => sys_storage_get_pid,
        syscall_nr::SYS_STORAGE_WAIT_RESUME_SHARE => sys_storage_wait_resume_share,
        syscall_nr::SYS_EXO_CACHE_MAINT => sys_exo_cache_maint,
        syscall_nr::SYS_EXO_EVENT_CREATE => sys_exo_event_create,
        syscall_nr::SYS_EXO_EVENT_SIGNAL => sys_exo_event_signal,
        syscall_nr::SYS_EXO_EVENT_QUERY => sys_exo_event_query,
        syscall_nr::SYS_EXO_LEASE_POLL => sys_exo_lease_poll,
        syscall_nr::SYS_EXO_LEASE_ACK => sys_exo_lease_ack,
        syscall_nr::SYS_EXO_LEASE_QUERY => sys_exo_lease_query,
        syscall_nr::SYS_EXO_LEASE_STATS => sys_exo_lease_stats,
        syscall_nr::SYS_EXO_ABI_QUERY => sys_exo_abi_query,
        syscall_nr::SYS_EXO_PT_COMMIT => sys_exo_pt_commit,
        syscall_nr::SYS_EXO_COMMIT => sys_exo_commit,
        syscall_nr::SYS_EXO_WAITSET_WAIT => sys_exo_waitset_wait,
        syscall_nr::SYS_EXO_WAITSET_CTL => sys_exo_waitset_ctl,
        syscall_nr::SYS_EXO_KILL => sys_exo_kill,
        syscall_nr::SYS_EXO_ABORT_ENV => sys_exo_abort_env,
        // Syscall 607 is intentionally unassigned. A `None` table entry is
        // the fail-closed ENOSYS result; do not restore the removed unkeyed route.
        syscall_nr::SYS_EXO_COMMIT_ENV => sys_enosys,
        syscall_nr::SYS_EXO_CREATE_ENV_V3 => sys_enosys,
        syscall_nr::SYS_EXO_INITIAL_IMAGE_PREPARED => sys_enosys,
        syscall_nr::SYS_EXO_SPAWN_ENDPOINT_BIND => sys_enosys,
        syscall_nr::SYS_EXO_INITIAL_IMAGE_QUARANTINE => sys_enosys,
        syscall_nr::SYS_EXO_CREATE_ENV_V3_RECONCILE => sys_enosys,
        syscall_nr::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE => sys_enosys,
        syscall_nr::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE => sys_enosys,
        syscall_nr::SYS_EXO_ABORT_ENV_RECONCILE => sys_enosys,
        syscall_nr::SYS_EXO_SET_PGFAULT_V1 => sys_exo_set_pgfault_v1,
        syscall_nr::SYS_EXO_PGFAULT_RETURN => sys_exo_pgfault_return,
        syscall_nr::SYS_SCHED_RESERVATION_CREATE => sys_sched_reservation_create,
        syscall_nr::SYS_SCHED_RESERVATION_UPDATE => sys_sched_reservation_update,
        syscall_nr::SYS_SCHED_RESERVATION_ATTACH => sys_sched_reservation_attach,
        syscall_nr::SYS_SCHED_RESERVATION_STATS => sys_sched_reservation_stats,
        syscall_nr::SYS_EXO_IRQ_AFFINITY_SET => sys_exo_irq_affinity_set,
        syscall_nr::SYS_EXO_IRQ_AFFINITY_GET => sys_exo_irq_affinity_get,
        syscall_nr::SYS_STORAGE_COMPLETION_PUSH => sys_enosys,
        syscall_nr::SYS_STORAGE_COMPLETION_POLL => sys_enosys,
        syscall_nr::SYS_EXO_RECLAIM_POLL => sys_exo_reclaim_poll,
        syscall_nr::SYS_EXO_RECLAIM_RELEASE => sys_exo_reclaim_release,
        syscall_nr::SYS_EXO_RECLAIM_STATUS => sys_exo_reclaim_status,
        syscall_nr::SYS_EXO_LINUX_FWD_CFG => sys_enosys,
        syscall_nr::SYS_EXO_LINUX_FWD_BIND => sys_enosys,
        syscall_nr::SYS_EXO_LINUX_PROC_IMAGE_ENROLL => sys_enosys,
        syscall_nr::SYS_EXO_ROOTFS_READ_AT => sys_enosys,
        syscall_nr::SYS_EXO_ROOTFS_METADATA_V1 => sys_enosys,
        syscall_nr::SYS_EXO_IMAGE_REPLACEMENT_V1 => sys_enosys,
        syscall_nr::SYS_EXO_MAPPING_LEASE_BIND => sys_enosys,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_BIND => sys_exo_execution_lifecycle_bind_v1,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT => sys_exo_execution_lifecycle_offer_submit_v1,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE => sys_exo_execution_lifecycle_endpoint_dequeue_v1,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK => sys_exo_execution_lifecycle_endpoint_ack_v1,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE => sys_exo_execution_lifecycle_creator_dequeue_v1,
        syscall_nr::SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK => sys_exo_execution_lifecycle_creator_ack_v1,
        syscall_nr::SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY => sys_exo_protected_endpoint_local_projection_verify_v1,
        syscall_nr::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE => sys_enosys,
    );
}
