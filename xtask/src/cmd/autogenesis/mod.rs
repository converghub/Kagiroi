//! v3 Autogenesis Epoch command surface.

use crate::env::arch::TargetArch;
use crate::paths::out_paths;
use crate::qemu::private_qmp::QmpEndpoint;
use crate::qemu::qmp::QmpConnection;
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod artifact;
mod constants;
#[path = "dev_loop/closeout.rs"]
mod dev_loop_closeout;
#[cfg(unix)]
#[path = "dev_loop/guest_linkage.rs"]
mod dev_loop_guest_linkage;
#[cfg(unix)]
#[path = "dev_loop/live_paths.rs"]
mod dev_loop_live_paths;
#[cfg(unix)]
#[path = "dev_loop/run.rs"]
mod dev_loop_run;
#[path = "dev_loop/support.rs"]
mod dev_loop_support;
mod development_cycle;
mod gate_plan;
mod goal_current;
mod host_gate;
mod impact;
mod impact_inputs;
mod preflight;
mod schema;
#[cfg(unix)]
mod target_artifact_stream_receipt;
#[path = "target/dispatch.rs"]
mod target_dispatch;
#[cfg(unix)]
mod target_live_attempt;
mod target_owned_process;
#[path = "target/reports.rs"]
mod target_reports;
#[path = "target/run.rs"]
mod target_run;
#[path = "target/runtime.rs"]
mod target_runtime;

use self::artifact::*;
use self::constants::*;
pub use self::constants::{DIAGNOSTIC_ROLE, VERSION};
use self::dev_loop_closeout::{DevLoopCloseoutInput, dev_loop_closeout_value};
#[cfg(unix)]
use self::dev_loop_live_paths::guest_preparations;
use self::dev_loop_run::{dev_loop_live_preselection, run_dev_loop, run_dev_loop_with_cycle_gates};
#[cfg(test)]
use self::dev_loop_support::classify_impact_path;
use self::dev_loop_support::{
    autogenesis_impact_report_from_paths, autogenesis_impact_report_value,
    autogenesis_impact_report_value_with_base, baseline_invalidation_from_impact_engine_value,
    changed_files_for_impact_base, changed_files_for_impact_base_after_parent_probe,
    dev_loop_baseline_report_value, dev_loop_missing_target_health_value,
    dev_loop_restore_baseline, ensure_or_read_dev_loop_target, minimal_verification_plan_value,
    scenario_selection_report_value, standalone_base_commit, standalone_impact,
    stop_dev_loop_ensured_target,
};
pub use self::development_cycle::run_development_cycle;
pub(crate) use self::development_cycle::workspace_generation;
use self::gate_plan::run_gate_plan;
use self::goal_current::run_goal_current;
use self::host_gate::run_host_gate;
use self::impact::*;
use self::preflight::run_preflight;
use self::target_dispatch::run_target;
use self::target_reports::{
    artifact_root_writable_probe, fast_path_readiness_report_value, preflight_baseline_probe_value,
    preflight_qmp_capability_probe_value, qemu_toolchain_probe_value, target_health_report_value,
    target_live_qmp_probe_value,
};
#[cfg(test)]
use self::target_run::target_start_fast_path_acceptance_eligible;
use self::target_run::{
    reclaim_dead_target_owned_resources, run_target_reclaim, run_target_start, run_target_stop,
};
#[cfg(test)]
use self::target_runtime::{autogenesis_build_env_plan_for_profile, qmp_endpoint_from_descriptor};
use self::target_runtime::{
    autogenesis_host_ram_backend_size_bytes, classify_persistent_target_failure,
    connect_target_qmp, execute_target_restore, execute_target_snapshot,
    persistent_target_qemu_args, prepare_autogenesis_host_ram_backend,
    prepare_target_vmstate_image, process_is_live, qemu_binary_for_profile, read_target_session,
    target_root_from_session_path,
};

mod cli;
pub use self::cli::*;
#[path = "qemu/live.rs"]
mod qemu_live;
use self::qemu_live::{
    dismiss_qmp_job_if_concluded, qmp_capability_probe, qmp_job_cleanup_failure_reason,
    qmp_job_cleanup_success, qmp_job_completion_failure_reason, qmp_job_completion_success,
    qmp_response_failure_reason, qmp_response_success, resume_after_restore,
    wait_for_qmp_job_conclusion,
};
mod hotload;
use self::hotload::dev_loop_hotload_enabled;
#[cfg(test)]
mod tests;
