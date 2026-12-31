//! Shared, durable Task protocol for host-first development assistance (#91/#99).
//! No task, receipt, or UI projection from this crate grants release authority.

#[cfg(unix)]
pub mod agent;
#[cfg(unix)]
mod canonical;
#[cfg(unix)]
mod canonical_reuse;
pub use autogenesis_core::cargo_artifact_policy;
#[cfg(unix)]
mod cargo_domain;
#[cfg(unix)]
pub mod claude;
#[cfg(unix)]
pub mod closeout;
#[cfg(unix)]
pub mod codex;
#[cfg(unix)]
pub mod dependency_references;
#[cfg(unix)]
mod deps;
#[cfg(unix)]
mod domain;
mod durable;
// #239 P4: the immutable dependency seed of one isolated Cargo gate.
#[cfg(unix)]
mod durable_fs;
#[cfg(unix)]
pub mod gate_seed;
#[cfg(unix)]
mod gate_seed_tree;
pub mod guest_build;
#[cfg(unix)]
pub mod host_ram;
#[cfg(unix)]
pub mod index;
// Whether accepted Tasks' branches fit HEAD and one another, for the owner.
#[cfg(unix)]
pub mod integration;
#[cfg(unix)]
pub mod isolated;
#[cfg(unix)]
pub mod maintenance_budget;
pub mod model;
#[cfg(unix)]
pub mod outcome;
pub mod patch;
#[cfg(unix)]
mod sealed_store;
// #445: the owner's passkeys (WebAuthn) for owner-only entrances.
#[cfg(unix)]
pub mod presence;
#[cfg(unix)]
pub mod reservation;
// External resident Tasks (create v4, #441/#444). The v4 reducer in it is
// part of `model`'s, so it is built wherever `model` is.
pub mod resident;
#[cfg(unix)]
pub mod runner;
#[cfg(unix)]
pub mod storage;
#[cfg(unix)]
pub mod store;
// #195 R2: APFS clones of a checked tree's files for the runtime's copies.
#[cfg(unix)]
mod tree_clone;
#[cfg(unix)]
pub mod verification_reuse;
#[cfg(unix)]
pub mod verification_reuse_context;
#[cfg(unix)]
pub mod verification_reuse_custody;
#[cfg(unix)]
pub mod verification_reuse_execution;
#[cfg(unix)]
pub mod verification_reuse_request;
#[cfg(unix)]
pub mod verification_reuse_retention;
#[cfg(unix)]
pub mod verification_reuse_validator;

pub use model::*;
#[cfg(unix)]
pub use store::FileTaskStore;
