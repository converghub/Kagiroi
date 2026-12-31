#![no_std]
#![cfg(test)]
#![feature(allocator_api)]

//! Host-testable architecture-neutral lifecycle cores.
//!
//! This test-only library compiles the same MappingLease and ProcMem group-exit
//! sources as the kernel binary. Architecture adapters, process lifecycle hooks,
//! and syscall policy remain in the kernel binary; this target exists only to
//! make the bounded exokernel mechanisms executable under `cargo test --lib`.

extern crate alloc;
#[path = "storage/retained_tokens_tests.rs"]
mod retained_tokens;
#[cfg(test)]
#[path = "storage/service_file.rs"]
mod service_file;

// Actual pipe/FD lifetime mechanisms; the full Linux FD-table adapter remains outside this harness.
#[path = "proc/descriptor_retirement.rs"]
mod descriptor_retirement;
#[path = "proc/descriptor_retirement_tests.rs"]
mod descriptor_retirement_tests;
// The shared native mechanism is exercised here through the Linux wait adapter
// and in kernel/tests/bell.rs.
#[allow(dead_code)]
#[path = "ipc/mod.rs"]
mod ipc;
#[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
use ipc::{bell, channel};
#[cfg(test)]
extern crate std;

use crate::sync::SharedMutex;

// Execute the production namespace custody and terminal corpus on the host.
// ACL constants come from the same build-generated input as the kernel;
// architecture publication and guest liveness remain outside this harness.
#[allow(dead_code)]
pub mod spec {
    pub mod generated {
        include!(concat!(env!("OUT_DIR"), "/kagiroi_generated.rs"));
    }
}
#[allow(
    dead_code,
    unused_imports,
    reason = "namespace ACL consumers are kernel adapters outside the host harness"
)]
#[path = "namespace/mod.rs"]
mod namespace;

#[cfg(test)]
#[allow(
    dead_code,
    reason = "the host tests run the copy rule; only the MMU setup reads the register value"
)]
#[path = "aarch64_mmu_config_contract.rs"]
pub(crate) mod aarch64_mmu_config_contract;
#[cfg(test)]
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "arch/aarch64/paging/data_leaf_run.rs"]
mod data_leaf_run;
#[cfg(test)]
#[path = "arch/aarch64/el0_features.rs"]
mod el0_features;
#[path = "arch/aarch64/el1_stack_core.rs"]
mod el1_stack_core;
#[path = "arch/aarch64/gic_redistributor_core.rs"]
mod gic_redistributor_core;
#[path = "arch/aarch64/handoff_timer_entry_core.rs"]
mod handoff_timer_entry_core;
#[path = "arch/aarch64/paging/initial_image_export_mapping_core.rs"]
mod initial_image_export_mapping_core;
#[cfg(all(test, target_arch = "aarch64"))]
#[path = "arch/aarch64/kernel_heap.rs"]
mod kernel_heap;
#[cfg(test)]
#[path = "arch/aarch64/machine_power_core.rs"]
mod machine_power_core;
#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64/memcmp.rs"]
mod memcmp;
#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64/memcpy.rs"]
mod memcpy;
#[path = "arch/aarch64/pci_controller_core.rs"]
mod pci_controller_core;
#[path = "arch/aarch64/pci_discovery_core.rs"]
mod pci_discovery_core;
#[path = "arch/aarch64/pci_irq_core.rs"]
mod pci_irq_core;
#[path = "arch/aarch64/secondary_dispatch_core.rs"]
mod secondary_dispatch_core;
#[path = "arch/aarch64/system_counter_core.rs"]
mod system_counter_core;
#[path = "arch/aarch64/paging/user_page_layout.rs"]
mod user_page_layout;
#[cfg(test)]
#[path = "arch/aarch64/virt_ram.rs"]
mod virt_ram;
#[path = "arch/x86_64/paging/publication_pair_core.rs"]
mod x86_page_table_publication_pair_core;
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "proc/arch/x86_runtime_pair_core.rs"]
mod x86_runtime_pair_core;

// Host mechanism tests execute the production IOMMU sources below. Serial
// output is diagnostic-only and cannot participate in an acceptance verdict,
// so the host library keeps the production call sites while discarding their
// bytes instead of introducing a second logging or proof path.
#[cfg(test)]
#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {{
        let _ = core::format_args!($($arg)*);
    }};
}

// Minimal guest-copy stubs for the registered-wait contract: the host library
// intentionally does not link kernel adapters.
#[cfg(all(target_arch = "aarch64", feature = "host-registered-wait-contract"))]
pub mod arch {
    pub mod aarch64 {
        pub mod usermode {
            pub fn copy_bytes_to_user_for_pid(
                _pid: u32,
                _out: u64,
                _bytes: &[u8],
            ) -> Result<(), ()> {
                panic!("registered-wait host fixture has no guest copyout")
            }
            pub mod context {
                #[derive(Clone, Copy, Debug, Eq, PartialEq)]
                pub enum SavedResultRefusalV1 {
                    ContextHeld,
                }
                pub fn try_set_saved_x0(
                    _pid: u32,
                    _value: u64,
                ) -> Result<(), SavedResultRefusalV1> {
                    panic!("registered-wait host fixture has no guest saved frame")
                }
            }
        }
    }
}

#[path = "cap/resource_authority_core.rs"]
pub mod cap_resource_authority_core;
#[path = "cap/resid.rs"]
mod res_table_resid;

// `cap/res_table.rs` is an architecture-neutral resource-multiplexing core.
// Recreate only its normal module path here so its reservation state machine
// and negative corpus execute under the host-testable kernel library target.
pub mod cap {
    #[cfg(test)]
    #[path = "shared_page_identity.rs"]
    pub(crate) mod shared_page_identity;
    #[cfg(feature = "host-registered-wait-contract")]
    pub use crate::RES_TABLE;
    #[path = "active_resource_observation_core.rs"]
    pub(crate) mod active_resource_observation_core;
    #[path = "initial_image_readonly.rs"]
    pub(crate) mod initial_image_readonly;

    pub mod resource_authority_core {
        pub use crate::cap_resource_authority_core::*;
    }
    pub mod resid {
        pub use crate::res_table_resid::ResId;
    }

    #[cfg(test)]
    pub mod res_table {
        pub use crate::res_table::*;
    }

    #[cfg(test)]
    pub mod lease {
        /// Host harness clock is fixed at zero. A positive expiry therefore does
        /// not expire under the current adapter's `now > expiry` check.
        /// These fixtures do not validate production expiry or an advancing clock.
        pub const fn now_tick() -> u64 {
            0
        }
    }

    #[cfg(test)]
    #[path = "auth_core.rs"]
    pub(crate) mod auth_core;
    #[cfg(test)]
    #[path = "sha256_accel.rs"]
    pub(crate) mod sha256_accel;
    mod sha256_accel_tests;
    #[cfg(test)]
    #[allow(
        dead_code,
        reason = "host harness compiles the complete production table API while exercising its terminal adapter"
    )]
    #[path = "table.rs"]
    pub(super) mod table;
    #[cfg(test)]
    #[allow(
        dead_code,
        reason = "the host harness signs through auth_core and tests the prepared key against it"
    )]
    #[path = "token_key.rs"]
    pub(crate) mod token_key;

    #[cfg(test)]
    static BOOT_SECRET: spin::Once<[u8; 32]> = spin::Once::new();

    #[cfg(test)]
    pub type Capability = abi::capability::CapToken;
    #[cfg(test)]
    pub use abi::capability::Rights;

    #[cfg(test)]
    pub fn init_secret(seed: &[u8; 32]) {
        BOOT_SECRET.call_once(|| *seed);
    }

    #[cfg(test)]
    pub fn make_mac(res_id: u32, rights: u32) -> u64 {
        let secret = BOOT_SECRET
            .get()
            .expect("host capability secret must be initialized");
        let authority = crate::RES_TABLE
            .authentication_snapshot_of(resid::ResId::new(res_id))
            .expect("host capability resource metadata must exist");
        let meta = authority.meta;
        assert_ne!(meta.generation, 0, "zero resource generation is invalid");
        auth_core::sign_capability_v3(
            secret,
            res_id,
            rights,
            meta.generation,
            meta.key_id,
            meta.expiry,
            authority.incarnation,
        )
    }

    #[cfg(test)]
    #[path = "projection_signing.rs"]
    mod projection_signing;
    #[cfg(test)]
    pub(crate) use projection_signing::sign_projection_with_pinned_authority;

    #[cfg(test)]
    pub(crate) fn verify_with_authority(
        cap: &Capability,
        authority: res_table::ResAuthoritySnapshotV1,
    ) -> bool {
        let Some(secret) = BOOT_SECRET.get() else {
            return false;
        };
        let meta = authority.meta;
        if meta.generation == 0 || (meta.expiry != 0 && lease::now_tick() > meta.expiry as u64) {
            return false;
        }
        auth_core::verify_capability_v3(
            secret,
            cap.res_id,
            cap.rights,
            meta.generation,
            meta.key_id,
            meta.expiry,
            authority.incarnation,
            cap.mac,
        )
    }
}

#[cfg(test)]
#[path = "arch/core_geometry.rs"]
mod host_core_geometry;

// The unified stop record mirror is architecture-neutral: execute its
// per-core first-wins claim, sequence, progress and frame-walk mechanism.
#[path = "stop/mirror.rs"]
mod stop_mirror;

// Mounted Kernel sources name `crate::sync::Mutex`; its witness has no stop
// mirror on the host.
#[path = "stop/host_witness.rs"]
mod stop;
#[path = "sync.rs"]
mod sync;
mod sync_tests;

#[cfg(test)]
pub mod proc {
    pub(crate) use crate::exit_completion_core;
    pub(crate) use crate::exit_completion_value;
    #[allow(
        dead_code,
        reason = "the architecture adapters outside the host harness use the rest"
    )]
    #[path = "image_replacement_observer.rs"]
    pub(crate) mod image_replacement_observer;
    pub(crate) use crate::bootinfo_seal;
    #[allow(
        dead_code,
        reason = "host tests exercise the production member custody without privileged runtime registry adapters"
    )]
    #[path = "initial_spawn_endpoint.rs"]
    pub(crate) mod initial_spawn_endpoint;
    #[path = "resident_owner_read.rs"]
    pub(crate) mod resident_owner_read;
    pub(crate) use crate::pid_generation_core;
    #[allow(
        dead_code,
        reason = "host tests exercise the actual AArch slot mutations without privileged adapters"
    )]
    #[path = "aarch_registration_core.rs"]
    pub(crate) mod aarch_registration_core;
    #[allow(
        dead_code,
        reason = "host regressions execute actual Proc address writer/owner backend without architecture adapters"
    )]
    #[path = "execution_address_identity.rs"]
    pub(crate) mod execution_address_identity;
    pub(crate) fn proc_group_exit_preclaimed_fail_stop() -> ! {
        panic!("exact Proc custody fail-stop")
    }
    const fn encode_pid(index: usize, generation: u16) -> u32 {
        ((generation as u32) << abi::proc::PID_INDEX_BITS_V1) | index as u32
    }
    pub const FIRST_USER_PID_INDEX: usize = 2;
    pub const MAX_ENVS: usize = abi::proc::PID_SLOT_COUNT_V1;
    #[cfg(feature = "host-registered-wait-contract")]
    pub fn current_pid() -> Option<u32> {
        let pid = REGISTERED_WAIT_CURRENT_PID.load(core::sync::atomic::Ordering::Acquire);
        (pid != 0).then_some(pid)
    }
    #[cfg(feature = "host-registered-wait-contract")]
    static REGISTERED_WAIT_CURRENT_PID: core::sync::atomic::AtomicU32 =
        core::sync::atomic::AtomicU32::new(0);
    /// Host fixture for the per-core current word. Only a peer PID a test
    /// installs is reported, on core 1; the local caller's `current_pid` is
    /// not a peer-core current. Production reads the actual per-core word.
    #[cfg(feature = "host-registered-wait-contract")]
    static REGISTERED_WAIT_PEER_CURRENT_PID: core::sync::atomic::AtomicU32 =
        core::sync::atomic::AtomicU32::new(0);
    #[cfg(feature = "host-registered-wait-contract")]
    pub fn current_pid_for_core(core: usize) -> Option<u32> {
        let pid = REGISTERED_WAIT_PEER_CURRENT_PID.load(core::sync::atomic::Ordering::Acquire);
        (core == 1 && pid != 0).then_some(pid)
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub(crate) fn set_registered_wait_peer_current_fixture(pid: u32) {
        REGISTERED_WAIT_PEER_CURRENT_PID.store(pid, core::sync::atomic::Ordering::Release);
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub(crate) fn publish_registered_wait_fixture(pid: u32) -> bool {
        pid != 0
            && REGISTERED_WAIT_CURRENT_PID
                .compare_exchange(
                    0,
                    pid,
                    core::sync::atomic::Ordering::AcqRel,
                    core::sync::atomic::Ordering::Acquire,
                )
                .is_ok()
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub(crate) fn retire_registered_wait_fixture(pid: u32) -> bool {
        REGISTERED_WAIT_CURRENT_PID
            .compare_exchange(
                pid,
                0,
                core::sync::atomic::Ordering::AcqRel,
                core::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub struct RegisteredWaitProcFixture;
    #[cfg(feature = "host-registered-wait-contract")]
    pub static PROC_TABLE: crate::sync::Mutex<RegisteredWaitProcFixture> =
        crate::sync::Mutex::new(RegisteredWaitProcFixture);
    #[cfg(feature = "host-registered-wait-contract")]
    impl RegisteredWaitProcFixture {
        pub fn get_opt(&self, pid: u32) -> Option<&()> {
            (current_pid() == Some(pid) && crate::sched::config::generation_is_published_exact(pid))
                .then_some(&())
        }
    }

    pub const fn pid_index(pid: u32) -> usize {
        abi::proc::pid_slot_v1(pid)
    }

    #[allow(
        dead_code,
        reason = "host harness compiles generation custody without the production lifecycle adapters"
    )]
    #[path = "unpublished_generation.rs"]
    pub(crate) mod unpublished_generation;
}

#[cfg(test)]
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "proc/bootinfo_seal.rs"]
mod bootinfo_seal;

#[cfg(test)]
pub mod sched {
    pub(crate) const DEFAULT_TIME_SLICE_TICKS: u32 = 3;

    #[cfg(feature = "host-registered-wait-contract")]
    pub mod execution_clone_origin {
        pub fn has_pending_clone_origin(_pid: u32) -> bool {
            false
        }
        pub fn prepare_clone_origin_resume(_pid: u32) -> bool {
            false
        }
    }

    #[cfg(not(feature = "host-registered-wait-contract"))]
    pub mod reservation {
        pub const RESERVATION_RESOURCE_TYPE: u8 =
            abi::capability::SCHED_RESERVATION_RESOURCE_TYPE_V1;

        // The basic host fixture has no reservation slots. The registered
        // wait fixture below compiles and exercises the actual bindings.
        pub const fn cpu_mask(_pid: u32) -> u64 {
            u64::MAX
        }
    }

    #[cfg(feature = "host-registered-wait-contract")]
    #[allow(
        dead_code,
        reason = "focused host contract compiles real reservation API without architecture callers"
    )]
    #[path = "reservation.rs"]
    pub mod reservation;

    pub mod arch {
        pub use crate::host_core_geometry::MAX_CORE;

        pub fn tick_count() -> u64 {
            // Host-only clock fixture; never guest timing or acceptance.
            crate::cap::lease::now_tick()
        }

        pub const fn max_core() -> usize {
            MAX_CORE
        }

        std::thread_local! {
            static ONLINE: core::cell::Cell<u64> = const { core::cell::Cell::new(1) };
        }

        pub fn online_cpu_bitmap() -> u64 {
            ONLINE.get()
        }

        // Only this test thread sees the second CPU. Restore the original
        // topology even if a fixture assertion unwinds.
        pub fn two_online_cores() -> impl Drop {
            struct Restore(u64);
            impl Drop for Restore {
                fn drop(&mut self) {
                    ONLINE.set(self.0);
                }
            }
            Restore(ONLINE.replace(3))
        }

        pub fn pid_state_generation_is_exact(pid: u32) -> bool {
            #[cfg(feature = "host-registered-wait-contract")]
            {
                super::config::generation_claim_is_exact(pid)
            }
            #[cfg(not(feature = "host-registered-wait-contract"))]
            {
                let _ = pid;
                false
            }
        }

        pub fn pid_state_generation_is_published_exact(pid: u32) -> bool {
            #[cfg(feature = "host-registered-wait-contract")]
            {
                crate::proc::current_pid() == Some(pid)
                    && super::config::generation_is_locally_published_exact(pid)
            }
            #[cfg(not(feature = "host-registered-wait-contract"))]
            {
                let _ = pid;
                false
            }
        }
        #[cfg(feature = "host-registered-wait-contract")]
        pub const fn tick_hz() -> u64 {
            1_000
        }
    }

    // Compile the production scheduler/config mechanism itself for host tests.
    // Its cfg(test) owner word replaces only the unavailable architecture PID
    // publication adapter; non-test AArch64 continues to use PID_STATE.
    #[allow(
        dead_code,
        reason = "EventTx host harness compiles the complete production config API while exercising exact generation admission"
    )]
    #[path = "config.rs"]
    pub mod config;

    // Exercise the same fixed first-failure recorder as the production config
    // guards; the host harness supplies no replacement recording logic.
    #[path = "config_failure_observation.rs"]
    pub(crate) mod config_failure_observation;

    #[cfg(not(feature = "host-registered-wait-contract"))]
    pub mod waitset {
        pub fn signal(_pid: u32, _mask: u64) {
            // Host mechanism tests intentionally do not emulate wakeup policy.
        }
    }

    #[cfg(feature = "host-registered-wait-contract")]
    #[allow(
        dead_code,
        reason = "focused host contract compiles real waitset API without emulating architecture dispatch"
    )]
    #[path = "waitset.rs"]
    pub mod waitset;

    #[cfg(feature = "host-registered-wait-contract")]
    pub mod perf {
        pub fn record_wait_wakeup(_ready: u64) {}
        pub fn record_reservation_run_ticks(_ticks: u64) {}
        pub fn record_reservation_throttle() {}
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub mod execution_retirement {
        pub fn begin_resource_mutation(
            pid: u32,
        ) -> Result<(), super::execution_retirement_core::ExecutionRetirementErrorV1> {
            if crate::proc::current_pid() == Some(pid)
                && super::config::generation_is_published_exact(pid)
            {
                Ok(())
            } else {
                Err(super::execution_retirement_core::ExecutionRetirementErrorV1::InvalidPid)
            }
        }
        pub fn begin_introduction(
            pid: u32,
        ) -> Result<(), super::execution_retirement_core::ExecutionRetirementErrorV1> {
            begin_resource_mutation(pid)
        }
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub fn wake_pid(_pid: u32) {
        panic!("host fixture does not publish runnable sources")
    }
    #[cfg(feature = "host-registered-wait-contract")]
    pub(crate) fn wake_pid_with_outcome(_pid: u32) -> timer_wake_core::WakePublicationV1 {
        timer_wake_core::WakePublicationV1::Rejected(
            timer_wake_core::WakeRejectReasonV1::ActivationUnavailable,
        )
    }

    pub mod execution_retirement_core {
        pub use crate::execution_retirement_core::*;
    }

    #[allow(
        dead_code,
        reason = "host tests execute exact source handoff/restoration primitives; architecture dispatch remains in the binary"
    )]
    #[path = "arch/aarch64/run_queue_core.rs"]
    pub(crate) mod aarch_run_queue_core;
    #[path = "blocked_wait_dispatch_core.rs"]
    pub(crate) mod blocked_wait_dispatch_core;
    mod blocked_wait_dispatch_tests;
    #[cfg(test)]
    #[path = "cpu_time_core.rs"]
    pub(crate) mod cpu_time_core;
    #[path = "creation_admission_phase.rs"]
    pub(crate) mod creation_admission_phase;
    #[allow(
        dead_code,
        reason = "the architecture adapters outside the host harness use the rest"
    )]
    #[path = "notification_wake_core.rs"]
    pub(crate) mod notification_wake_core;
    #[path = "timed_wait_dispatch_core.rs"]
    pub(crate) mod timed_wait_dispatch_core;
    mod timed_wait_dispatch_tests;
    #[allow(
        dead_code,
        reason = "the architecture adapters outside the host harness use the rest"
    )]
    #[path = "timer_wake_core.rs"]
    pub(crate) mod timer_wake_core;
    #[cfg(test)]
    #[path = "arch/aarch64/wait_wake_core.rs"]
    mod wait_wake_core;
}

/// Fixed service identities referenced by the production config mechanism.
/// The host harness exposes identities only; it does not emulate service
/// scheduling policy.
#[cfg(test)]
pub mod storage {
    pub const ORCHESTRATOROS_PID: u32 = 1;
    pub const DISPLAYOS_PID: u32 = 2;
    pub const STORAGEOS_PID: u32 = 3;
    pub const NETWORKOS_PID: u32 = 4;
    pub const DIAGNOSTICSOS_PID: u32 = 5;
}

#[cfg(test)]
pub mod event {
    pub mod arch {
        pub fn notify_target(target_pid: u32) {
            // Keep the production readiness effect. Hardware dispatch belongs to
            // the architecture adapter and is not emulated by this host fixture.
            crate::sched::waitset::signal(target_pid, abi::waitset::WAITSET_IPC_STOR);
        }
    }

    pub mod tx {
        pub(crate) use crate::event_tx::*;
    }
}

// EventTx is included from its production source so Apple Silicon host tests
// execute the real slot, endpoint-generation, and RES coupling mechanisms.
#[cfg(test)]
#[allow(
    dead_code,
    reason = "host harness compiles the complete production EventTx API while exercising terminal operation custody"
)]
#[path = "event/tx.rs"]
pub mod event_tx;

#[cfg(test)]
#[path = "protected_endpoint.rs"]
mod protected_endpoint;

#[path = "memory/allocator_provenance_core.rs"]
pub mod allocator_provenance_core;
#[path = "memory/chunked_records.rs"]
pub(crate) mod chunked_records;
#[path = "memory/execution_address_identity_core.rs"]
pub mod execution_address_identity_core;
#[cfg(test)]
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "sched/execution_clone_origin_core.rs"]
mod execution_clone_origin_core;
#[path = "sched/execution_creation.rs"]
pub mod execution_creation;
#[allow(
    dead_code,
    reason = "host tests execute the caller-zero Phase 6 A1 lifecycle FSM foundation"
)]
#[path = "sched/execution_lifecycle.rs"]
mod execution_lifecycle;
#[cfg(test)]
#[path = "memory/irq_ring_allocation.rs"]
mod irq_ring_allocation;
// The access gate is a disconnected mechanism foundation. Its own unit tests
// compile here, but the host library exports no alternate production authority.
#[path = "memory/mapping_lease/alloc_and_map_observation.rs"]
mod alloc_and_map_observation;
#[path = "memory/mapping_lease/bind_publication.rs"]
mod bind_publication;
#[cfg(test)]
#[path = "arch/aarch64/cache_range.rs"]
mod cache_range;
#[path = "memory/capability_input.rs"]
mod capability_input;
#[cfg(test)]
#[path = "arch/aarch64/usermode/context_snapshot_core.rs"]
mod context_snapshot_core;
#[path = "memory/mapping_lease/deferred_batch.rs"]
mod deferred_batch;
#[path = "memory/mapping_lease/endpoint_mmio_observation.rs"]
mod endpoint_mmio_observation;
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "sched/execution_retirement_core.rs"]
pub mod execution_retirement_core;
#[allow(
    dead_code,
    reason = "host harness compiles the generic execution-access mechanism without production adapters"
)]
#[path = "sched/execution_user_access_tests.rs"]
mod execution_user_access_core;
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "sched/hint_core.rs"]
pub mod hint_core;

#[cfg(test)]
#[path = "arch/aarch64/usermode/scoped_ttbr0_core.rs"]
mod scoped_ttbr0_core;

#[test]
fn linux_dispatch_releases_its_address_scope_before_handoff() {
    let source = include_str!("arch/aarch64/syscall/trap_entry.rs");
    let route = source.find("dispatch_trap(tf, nr, current_pid").unwrap();
    assert!(!source.contains("image_replacement_observer::"));
    assert!(
        source
            .find("handoff_consume_syscall_budget_on_trap(pid, nr)")
            .unwrap()
            < route
    );
    let native = source[route..].find("        match nr {").unwrap() + route;
    let body = &source[route..native];
    let bridge = include_str!("proc/resident_call.rs");
    let trap_route = bridge.split_once("pub(crate) fn dispatch_trap(").unwrap().1;
    assert!(
        trap_route
            .find("own_image_custody::swap_own_image(call.pid(), tf)")
            .unwrap()
            < trap_route.find("dispatch_scoped(tf, call)").unwrap()
    );
    let selected = trap_route.find("Call::select(nr, current_pid)").unwrap();
    assert!(
        selected
            < trap_route
                .find("own_image_custody::swap_own_image(call.pid(), tf)")
                .unwrap()
    );
    let reserved = trap_route.find("is_reserved_pid(call.pid())").unwrap();
    assert!(
        selected < reserved
            && reserved
                < trap_route
                    .find("own_image_custody::swap_own_image(call.pid(), tf)")
                    .unwrap()
    );
    let dispatch = bridge.split_once("pub(crate) fn dispatch(").unwrap().1;
    let dispatch = dispatch.split_once("\n}").unwrap().0;
    assert!(dispatch.contains("let (pid, nr) = call.into_parts();"));
    assert!(!dispatch.contains("current_pid()"));
    assert_eq!(body.matches("call.address_scope(").count(), 1);
    assert!(body.contains("resident_call::dispatch(tf, call)"));
    assert_eq!(
        body.matches("crate::proc::resident_call::dispatch(")
            .count(),
        1
    );
    assert!(body.contains("Some(current) if current == pid"));
    assert!(body.contains("None => installed_ttbr0.fail_stop()"));
    let enter = body.find("enter_ttbr0_for_pid(pid)").unwrap();
    let dispatch = body.find("crate::proc::resident_call::dispatch(").unwrap();
    let restore = body.find("installed_ttbr0.restore_infallible()").unwrap();
    let successor = body
        .find("capture_installed_ttbr0_successor_receipt()")
        .unwrap();
    let release = body
        .find("installed_ttbr0.disarm_and_release_infallible(successor)")
        .unwrap();
    let handoff = body
        .find("linux_dispatch_handoff_if_current_blocked(tf, current_pid, nr)")
        .unwrap();
    assert!(enter < dispatch && dispatch < restore && restore < handoff);
    assert!(dispatch < successor && successor < release && release < handoff);
}

#[path = "cap/image_grant.rs"]
mod image_grant;

#[allow(
    dead_code,
    reason = "hardware transport executes the remaining request queries"
)]
#[path = "proc/image_mutation_batch.rs"]
mod image_mutation_batch;

#[allow(
    dead_code,
    reason = "the hardware adapter compat/linux/own_image.rs drives it"
)]
#[path = "proc/image_staging.rs"]
mod image_staging;

#[cfg(test)]
#[path = "sched/futex_queue.rs"]
mod futex_queue;
#[cfg(test)]
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "memory/io_copy.rs"]
mod io_copy;
#[path = "memory/io_copy_tests.rs"]
mod io_copy_tests;

#[path = "proc/child_completion.rs"]
pub(crate) mod child_completion;
#[path = "memory/endpoint_mmio_core.rs"]
mod endpoint_mmio_core;
#[path = "arch/aarch64/usermode/copy/query_output_core.rs"]
mod endpoint_mmio_query_output_core;
#[allow(
    dead_code,
    reason = "the architecture adapters outside the host harness use the rest"
)]
#[path = "proc/exit_completion_core.rs"]
pub(crate) mod exit_completion_core;
#[path = "proc/exit_completion_value.rs"]
pub(crate) mod exit_completion_value;
#[path = "memory/image_copy.rs"]
mod image_copy;
#[path = "memory/image_entry.rs"]
mod image_entry;
#[path = "arch/aarch64/paging/kernel_alias_core.rs"]
mod kernel_alias_core;
#[cfg(test)]
#[path = "arch/aarch64/live_code_core.rs"]
mod live_code_core;
#[path = "memory/mapping_lease/member_admission.rs"]
mod member_admission;
#[path = "memory/page_resource_publication.rs"]
mod page_resource_publication;
#[path = "memory/physical_access_core.rs"]
mod physical_access_core;
#[path = "proc/pid_generation_core.rs"]
pub mod pid_generation_core;
#[path = "sched/preempt_event_core.rs"]
pub mod preempt_event_core;
#[path = "memory/proc_mem_group_exit_core.rs"]
pub mod proc_mem_group_exit_core;
#[path = "memory/ram_resource.rs"]
pub(crate) mod ram_resource;
#[path = "memory/mapping_lease/registry.rs"]
mod registry;
#[allow(
    dead_code,
    reason = "host harness compiles the resource table while production x86 adapters are excluded"
)]
#[path = "cap/res_table.rs"]
pub mod res_table;
#[cfg(test)]
#[path = "proc/retained_exit.rs"]
mod retained_exit;
#[cfg(test)]
#[path = "proc/signal_target_core.rs"]
mod signal_target_core;
#[path = "memory/mapping_lease/types.rs"]
mod types;

pub(crate) use deferred_batch::acquire_deferred_mutation_batch_guard_for_roots_exact_v1;
pub use registry::MappingLeaseRegistry;
#[cfg(test)]
pub(crate) use registry::{
    ProtectedEndpointArchitectureMappingCustodyV1, ProtectedEndpointMappingEffectOwnerV1,
    ProtectedEndpointMappingLeaseOwnerV1, reserve_protected_endpoint_mapping_lease,
};

#[cfg(test)]
pub mod memory {
    pub(crate) use crate::allocator_provenance_core;
    pub(crate) use crate::endpoint_mmio_core;
    pub(crate) use crate::execution_address_identity_core;
    pub(crate) use crate::image_copy;
    pub(crate) use crate::page_resource_publication;
    pub(crate) use crate::proc_mem_group_exit_core;
    pub(crate) use crate::ram_resource;
    pub mod mapping_lease {
        pub(crate) use crate::member_admission::RootMemberRegistrationV1;
        pub(crate) use crate::registry::protected_endpoint_mapping_pair_receipts_resident_exact_v1;
        pub(crate) use crate::{AddressSpaceIdentity, MappingLeaseRegistry};
        pub(crate) use crate::{
            ProtectedEndpointArchitectureMappingCustodyV1, ProtectedEndpointMappingEffectOwnerV1,
            ProtectedEndpointMappingLeaseOwnerV1, ProtectedEndpointMappingLeaseReceiptV1,
            ProtectedEndpointMappingLeaseSpecV1, reserve_protected_endpoint_mapping_lease,
        };
    }
}
#[cfg(test)]
pub use res_table::RES_TABLE;
pub use types::{
    AddressSpaceIdentity, MappingLeaseBindOutcome, MappingLeaseKernelError,
    MappingLeasePageObservation,
};
#[cfg(test)]
pub(crate) use types::{
    MappingLeaseExactOutputPageV1, MappingLeaseTransientOutputOwnerV1,
    ProtectedEndpointMappingLeaseReceiptV1, ProtectedEndpointMappingLeaseSpecV1,
};

pub const MAPPING_LEASE_MAX_ADDRESS_SPACES: usize = 128;
pub const MAPPING_LEASE_MAX_ADDRESS_SPACE_MEMBERS: usize = 4096;
pub const MAPPING_LEASE_MAX_LIVE_LEASES: usize = 32;

static MAPPING_LEASE_LIFECYCLE: SharedMutex<()> = SharedMutex::new(());
static MAPPING_LEASE_REGISTRY: SharedMutex<MappingLeaseRegistry> =
    SharedMutex::new(MappingLeaseRegistry::new());

#[cold]
fn mapping_lease_terminal_fail_stop() -> ! {
    panic!("host MappingLease batch guard invariant failure")
}

#[cfg(test)]
#[path = "memory/mapping_lease/tests.rs"]
mod tests;

// Compile the production generation-bound IOMMU mechanism into the existing
// host-testable Kernel library. Every host exercises the same production
// fail-closed architecture mechanism; no endpoint/domain authority constructor
// or alternate acceptance path is supplied by the harness.
#[cfg(test)]
#[path = "iommu/mod.rs"]
mod iommu;

#[cfg(test)]
#[path = "arch/aarch64/syscall/root_mutation_request.rs"]
mod root_mutation_request;

#[cfg(test)]
mod root_mutation_request_order_tests {
    #[test]
    fn authority_capture_never_reenters_user_copy_beneath_mapping_custody() {
        let source = include_str!("arch/aarch64/syscall/stats_cap_iommu.rs");
        let capture = source
            .split_once("    fn capture_with_additional(")
            .expect("root capture")
            .1
            .split_once("    const fn target_pid(")
            .expect("end capture")
            .0;
        assert!(
            !capture.contains("read_user_cap("),
            "root authority capture must consume an owned request: user copy takes MappingLease again"
        );
        assert!(!capture.contains("root_cap_ptr"));
        assert!(capture.contains("ExactCapabilityMutationAuthorityV1::capture"));
        assert!(capture.contains("revalidate_all()"));
        assert!(capture.contains("verify_with_authority("));
    }

    #[test]
    fn both_mapping_callers_finish_root_input_before_target_custody() {
        for (source, begin, end) in [
            (
                include_str!("arch/aarch64/syscall/entry_resume_alloc_handoff.rs"),
                "fn sys_exo_alloc_and_map(",
                "struct AarchIrqRingPageAllocatorV1",
            ),
            (
                include_str!("arch/aarch64/syscall/wait_memcpy_reclaim.rs"),
                "fn sys_exo_page_map(",
                "fn sys_exo_",
            ),
        ] {
            let body = source.split_once(begin).expect("mapping caller").1;
            let body = body.split_once(end).expect("caller end").0;
            let read = body
                .find("RootMutationRequestV1::read_with")
                .expect("owned input");
            let address = body
                .find("ExactPageTableMutationAuthorityV1::capture")
                .expect("target custody");
            let authority = body
                .find("RootMutationAuthorityV1::capture_with_additional")
                .expect("exact authentication");
            assert!(read < address && address < authority);
            assert_eq!(body.matches("RootMutationRequestV1::read_with").count(), 1);
            assert!(!body[address..].contains("read_user_cap"));
            assert!(!body[address..].contains("RootMutationAuthorityV1::capture(root_cap_ptr)"));
        }
    }
}

#[cfg(test)]
mod closed_image_retirement_source_tests {
    // Structural connection guards complement the actual RES tests. They do
    // not execute the privileged ProcMem, page-table or runtime adapters.
    fn ordered(source: &str, required: &[&str]) {
        let mut rest = source;
        for item in required {
            rest = rest
                .split_once(item)
                .unwrap_or_else(|| panic!("missing {item}"))
                .1;
        }
    }

    #[test]
    fn local_translation_root_is_parked_before_the_last_table_can_be_reused() {
        let paging = include_str!("arch/aarch64/paging.rs");
        let reclaim = paging
            .split_once("fn reclaim_physical_infallible(mut self)")
            .unwrap()
            .1
            .split_once("impl Drop for UserPageTableReclaimDetachedStateV1")
            .unwrap()
            .0;
        ordered(
            reclaim,
            &[
                "if ttbr_base(unsafe { read_ttbr0() }) == plan.context.root_phys()",
                "&& !install_permanent_parked_ttbr0()",
                "paging_post_effect_ack_fail_stop();",
                "USERHI12_L3_STATE.lock()",
                "page_pool.provenance.commit_return_infallible(token)",
            ],
        );
        let park = paging
            .split_once("fn install_permanent_parked_ttbr0()")
            .unwrap()
            .1
            .split_once("pub(crate) enum ReversibleParkedTtbr0ErrorV1")
            .unwrap()
            .0;
        ordered(
            park,
            &[
                "PARKED_TTBR0_SCOPED_CUSTODY_ACTIVE[core].load(",
                "parked_ttbr0_root_phys()",
                "install_ttbr0_with_full_barriers(parked_root_phys)",
                "if readback_raw != parked_root_phys || !completion.is_complete()",
                "paging_post_effect_ack_fail_stop();",
            ],
        );
    }
}

#[cfg(test)]
mod x86_page_table_publication_pair_tests {
    use super::x86_page_table_publication_pair_core::*;
    use alloc::{vec, vec::Vec};

    #[test]
    fn a_pair_publishes_both_roots_or_neither() {
        use X86PageTablePublicationPairPreflightEntryV1 as Entry;
        let entry = |n: u32| Entry {
            identity_canonical: true,
            full_pid: n,
            pid_slot: n as usize,
            root: u64::from(n) << 12,
            root_generation: u64::from(n) + 6,
            token_root: u64::from(n) << 12,
            token_root_generation: u64::from(n) + 6,
            claim_slot: n as usize + 2,
            reserved_claim_slot: n as usize + 2,
            claim_ptr_exact: true,
            claim_registered: true,
            claim_strong_count: 2,
            token_custody_exact: true,
            resident_root: u64::from(n) << 12,
            resident_root_generation: u64::from(n) + 6,
            resident_endpoint_pid: n,
            resident_endpoint_count: 1,
            writer_bound_exact: true,
            custody_reserved_exact: true,
        };
        let publish = |entries, tail| {
            let mut published = Vec::new();
            let admitted = for_each_x86_page_table_publication_pair_ordinal_after_preflight_v1(
                entries,
                tail,
                |ordinal| published.push(ordinal),
            );
            (admitted, published)
        };
        let valid = [entry(1), entry(2)];
        assert_eq!(publish(valid, true), (true, vec![0, 1]));
        assert_eq!(
            x86_page_table_publication_pair_reverse_ordinals_v1(),
            [1, 0]
        );
        assert_eq!(publish(valid, false), (false, vec![]));
        let mut first = valid;
        first[0].identity_canonical = false;
        assert_eq!(publish(first, true), (false, vec![]));
        let broken: &[fn(&mut Entry)] = &[
            // 1 つ目（entry(1)）と同じ PID、枠、root、claim。
            |e| (e.full_pid, e.resident_endpoint_pid) = (1, 1),
            |e| e.pid_slot = 1,
            |e| (e.root, e.token_root, e.resident_root) = (1 << 12, 1 << 12, 1 << 12),
            |e| (e.claim_slot, e.reserved_claim_slot) = (3, 3),
            |e| (e.full_pid, e.resident_endpoint_pid) = (0, 0),
            |e| (e.root, e.token_root, e.resident_root) = (0, 0, 0),
            |e| {
                (e.root_generation, e.token_root_generation) = (0, 0);
                e.resident_root_generation = 0;
            },
            |e| e.identity_canonical = false,
            |e| e.token_root = 1 << 12,
            |e| e.token_root_generation += 1,
            |e| e.reserved_claim_slot += 1,
            |e| e.claim_ptr_exact = false,
            |e| e.claim_registered = false,
            |e| e.claim_strong_count = 1,
            |e| e.claim_strong_count = 3,
            |e| e.token_custody_exact = false,
            |e| e.resident_root += 0x1000,
            |e| e.resident_root_generation += 1,
            |e| e.resident_endpoint_pid = 1,
            |e| e.resident_endpoint_count = 0,
            |e| e.writer_bound_exact = false,
            |e| e.custody_reserved_exact = false,
        ];
        for (case, change) in broken.iter().enumerate() {
            let mut entries = valid;
            change(&mut entries[1]);
            assert_eq!(publish(entries, true), (false, vec![]), "case {case}");
        }
    }
}

// Execute the production metadata core, without privileged page-table adapters.
#[allow(
    dead_code,
    reason = "the adapter uses additional metadata operations outside the host harness"
)]
mod aarch64_record {
    use crate::cap::resid::ResId;
    use abi::errno::{EBUSY, EINVAL, ENOMEM};
    use alloc::vec::Vec;
    type Errno = isize;
    const PAGE_SIZE: u64 = 4096;
    const LOW_USER_BLOCK_SIZE: u64 = 0x20_0000;
    const PERM_X: u32 = 1 << 2;
    const LOW_USER_LIMIT: u64 = 0x4000_0000;
    include!("memory/arch/aarch64_record.rs");
}

#[path = "memory/shared_mapping_arguments.rs"]
mod mapping_arguments;
#[path = "memory/memory_change_gate.rs"]
mod memory_change_gate;
#[path = "memory/shared_mapping_owner.rs"]
mod shared_mapping_owner;
