#![no_std]

pub mod aarch64_private_memory;
pub mod agent_workspace;
pub mod alloc_and_map_failure;
mod arch_ids;
pub mod artifact;
pub mod boot_archive;
pub mod boot_view;
pub mod bootchk;
pub mod bootinfo;
pub mod cache;
pub mod call_filter;
#[path = "cap.rs"]
pub mod capability;
pub mod channel;
pub mod child_exit;
pub mod commit;
pub mod compat_connection;
pub mod compat_turn;
pub mod dev_hotload;
pub mod diagnostic_turn;
pub mod dispatch_wait;
pub mod endpoint_dma;
pub mod endpoint_mmio;
pub mod endpoint_mmio_failure;
pub mod errno;
pub mod eval;
pub mod event;
pub mod eventtx;
pub mod execution_creation;
pub mod execution_lifecycle;
pub mod execution_lifecycle_clone;
pub mod execution_lifecycle_digest;
pub mod execution_rejection;
pub mod fatal_page_fault_failure;
pub mod fido_device;
pub mod fido_hid;
pub mod fifo_bytes;
pub mod fork_rejection;
pub mod gpu_arm;
pub mod gpu_parent_state;
pub mod gpu_progress;
pub mod graphics_bootinfo;
pub mod gsp;
pub mod gsp_v1;
pub mod guest_codex_auth;
pub mod image_fill_diagnostic;
pub mod image_replacement;
pub mod image_replacement_observer;
pub mod image_replacement_timing;
pub mod initial_image_activation;
pub mod initial_image_export;
pub mod initial_image_readonly;
pub mod input;
pub mod input_evidence;
pub mod input_lifecycle;
pub mod iommu;
pub mod iommu_activation;
pub mod iommu_bootinfo;
pub mod iommu_control;
pub mod iommu_probe;
pub mod ipc;
pub mod kernel_code;
pub mod kex_wire;
pub mod klog2;
pub mod lease;
pub mod linux_compat_ephemeral;
pub mod linux_compat_private_name;
pub mod linux_credentials;
pub mod linux_descriptor;
pub mod linux_dirent;
pub mod linux_entry;
pub mod linux_fido_sysfs;
pub mod linux_forward;
pub mod linux_futex;
pub mod linux_initial_stack;
pub mod linux_memory;
pub mod linux_operation;
pub mod linux_rootfs_defaults;
#[cfg(test)]
#[path = "linux_rootfs_defaults/tests.rs"]
mod linux_rootfs_defaults_tests;
pub mod linux_seccomp;
pub mod linux_stat;
pub mod linux_statx;
pub mod linux_termios_defaults;
pub mod linux_workspace;
pub mod log;
pub mod mapping_lease;
pub mod maptx;
pub mod namespace;
pub mod native_display;
pub mod native_heap_failure;
pub mod native_scope;
pub mod net;
pub mod obs;
pub mod pci_irq;
pub mod pgfault;
pub mod poll_arm;
pub mod proc;
pub mod proc_event;
pub mod proc_ipc;
pub mod proc_self;
pub mod proof;
pub mod protected_endpoint;
pub mod reclaim;
pub mod rootfs;
pub mod sched;
pub mod sched_config_failure;
pub mod self_resource_facts;
pub mod shared_page_mapping_failure;
pub mod signal;
pub mod signal_upcall;
pub mod slog;
pub mod spawn;
pub mod stop_record;
pub mod storage;
pub mod storage_channel;
pub mod storage_commit;
pub mod supervisor_turn;
pub mod surfv2;
pub mod svc_redirect;
pub mod swap;
pub mod syscall;
pub mod version;
pub mod vfs_mount;
pub mod virtio;
pub mod virtio_console;
pub mod virtio_pci_bootinfo;
pub mod waitset;
pub mod wasm_policy;
pub mod withheld;
pub mod xchan2;

/// AArch64 live-entry trial only. SYS_EXO_TELEMETRY with x2 set to
/// this tag and exactly 40 bytes at x0. The five LE words are the tag,
/// restored generation, quarantined generation, expected and observed
/// counter. A normal TelemetryV1 buffer is larger and cannot be confused
/// with this diagnostic. There is no operation for changing an image.
pub const LIVE_ROLLBACK_OBSERVATION_V1: u64 = u64::from_le_bytes(*b"KEL1OBS1");
pub type LiveRollbackObservationV1 = [u64; 5];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TelemetryV1 {
    pub version: u32,
    pub quantum_preempts: u64,
    pub scheduler_ticks: u64,
    pub user_page_faults: u64,
    pub last_user_page_fault_addr: u64,
    pub last_user_page_fault_code: u32,
    pub last_user_page_fault_pid: u32,
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::wasm_policy::*;
    use crate::sched::ProcSchedPolicyV1;

    #[test]
    fn sched_policy_validation_accepts_basic() {
        let mut policy = SchedPolicyV1 {
            version: 1,
            policy: ProcSchedPolicyV1::Weighted as u16,
            base_timeslice_ms: 5,
            max_timeslice_ms: 10,
            band_count: 1,
            ..Default::default()
        };
        policy.bands[0].weight_ppm = 1_000_000;
        policy.bands[0].min_share_ppm = 500_000;
        assert!(validate_sched_policy(&policy).is_ok());
    }

    #[test]
    fn sched_plan_rejects_weight_overflow() {
        let mut policy = SchedPolicyV1 {
            version: 1,
            policy: ProcSchedPolicyV1::Weighted as u16,
            base_timeslice_ms: 1,
            max_timeslice_ms: 2,
            band_count: 2,
            ..Default::default()
        };
        policy.bands[0].weight_ppm = 800_000;
        policy.bands[1].weight_ppm = 400_000; // total 1_200_000 -> invalid
        let plan = SchedPlanV1 {
            version: 1,
            policy,
            entry_count: 0,
            ..Default::default()
        };
        let err = validate_sched_plan(&plan).unwrap_err();
        assert!(matches!(
            err,
            SchedPolicyValidationError::WeightOverflow {
                total_ppm: 1_200_000
            }
        ));
    }

    #[test]
    fn mem_policy_validation_catches_min_overflow() {
        let mut policy = MemPolicyV1 {
            version: PolicyVersion(1),
            pool_count: 1,
            ..Default::default()
        };
        policy.pools[0].pool_id = MemPoolId(1);
        policy.pools[0].min_bytes = 4;
        policy.pools[0].max_bytes = 4;
        policy.global.watermark_low_bytes = 1;
        policy.global.watermark_high_bytes = 2;
        // total memory smaller than min sum (watermark は有効な値にする)
        let err = validate_mem_policy(&policy, 3).unwrap_err();
        assert!(matches!(
            err,
            MemPolicyValidationError::MinBytesTooLarge { .. }
        ));
    }
}
