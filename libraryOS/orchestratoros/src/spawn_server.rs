#![allow(unsafe_code)]

pub(crate) mod create_diagnostic;
mod endpoint_mmio_probe;
mod execution_lifecycle_production;
mod gio_probe;
mod gpu_armed;
#[allow(
    dead_code,
    reason = "config owner retains effect results for reconciliation"
)]
mod gpu_config;
mod gpu_endpoint;
#[allow(
    dead_code,
    reason = "negative fault poll caller connection is in progress; no authority is minted"
)]
mod gpu_fault;
#[allow(
    dead_code,
    reason = "negative fault guard caller connection is in progress; no proof is published"
)]
mod gpu_guard;
mod gpu_progress;
#[allow(
    dead_code,
    reason = "GPU admission caller is pending; retained RAM preparation never grants DMA activation"
)]
mod gpu_ram;
mod gpu_stage;
#[allow(
    dead_code,
    reason = "GPU admission connection is in progress; descriptors grant no authority"
)]
mod gpu_transport;
#[cfg_attr(test, path = "spawn_server/hello_sink_admission_tests.rs")]
mod hello_sink_admission;
#[allow(dead_code)]
mod initial_image_admission_custody;
pub(crate) mod initial_image_cleanup;
mod loop_wake;
mod machine_power;
pub(crate) mod namespace_lease;
mod native_bootstrap;
mod proc_ipc_parent;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
pub(crate) mod resident;
mod sealed_oci_source;
#[cfg(any(
    test,
    all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    )
))]
mod supervisor;
mod tracked_sink_admission;
mod wayland_channel;

include!("spawn_server/prelude_bootstrap.rs");
include!("spawn_server/reservation_pool.rs");
include!("spawn_server/bootstrap_ring_transport.rs");
include!("spawn_server/request_v1.rs");
include!("spawn_server/request_v2.rs");
include!("spawn_server/request_v3.rs");
#[cfg(any(
    test,
    all(
        feature = "stream-tls-diagnostic",
        debug_assertions,
        not(feature = "codex-host-callback")
    )
))]
#[path = "spawn_server/parallel_tls.rs"]
mod parallel_tls;
include!("spawn_server/request_v2_inner.rs");
include!("spawn_server/spawn_plan_kex_import.rs");
include!("spawn_server/manifest_policy_grants.rs");
