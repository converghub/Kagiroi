//! `kagiroi-broker`: Phase 2b-1 of docs/plans/build-broker-rust-redesign-v1-20261024.md.
//!
//! The binary is the standard broker entry (`out/broker/bin/kagiroi-broker`,
//! installed per checkout by `scripts/kagiroi_broker_install.py`, plan
//! §12.31) and keeps the contract the removed bash broker established, from
//! `xtask/support/broker-policy.v1.json`: the pre-exec stage (early
//! environment checks, argv grammar, execution class, command shapes, the
//! native pre-exec decision, repository discovery and the source-independent
//! checks), `--print-source-generation`, the `--check-instructions` delegate
//! and the complete authority-free-local-diagnostic flight with its
//! singleflight guard (`flight`).  Lanes and recoveries the binary does not
//! implement, and the later stages of the other execution classes, stop with
//! the typed block `broker_stage_not_implemented` before any lease, state or
//! child.
//!
//! All of its output is
//! `role=diagnostic_fallback`, `acceptance_eligible=false`,
//! `release_proof=false`.

pub mod argv;
pub mod boundary_checker_sources;
mod bounded_payload_hash;
pub mod capture;
pub mod cargo_artifact;
pub mod cargo_capsule;
pub mod cargo_tool;
pub mod command;
pub mod compiler_wrapper;
pub mod completed_owner;
pub mod containerization_producer;
pub mod containerization_projection;
pub mod cycle_orphan;
pub mod devcycle;
pub mod docgen;
pub mod docgen_recovery;
pub mod entry_lock;
pub mod envscan;
pub mod evidence;
pub mod explain;
pub mod flight;
pub mod fsio;
pub mod gitio;
pub mod glob;
pub mod guard;
pub mod host_admission;
mod host_jobs;
pub mod hostproc;
pub mod identity;
pub mod instruction_check;
pub mod lanes;
pub mod native_guest;
pub mod native_launch;
pub mod native_recovery;
pub mod native_resources;
pub mod native_supervision;
pub mod output;
pub mod policy;
pub mod prebuilt;
pub mod preexec;
pub mod protected_assets;
pub mod protected_data;
pub mod publication_failure;
mod record_signature;
pub(crate) mod reserved_publication;
pub mod runtime;
pub mod scheduler;
pub mod schema;
pub mod shapes;
pub mod signals;
pub mod source_context_issue;
pub mod sourcegen;
pub mod supervise;
#[cfg(test)]
mod test_files;
mod waiting;
