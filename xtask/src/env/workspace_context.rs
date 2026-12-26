//! The tree an xtask process operates on (#195, #239 K3-1/K3-2a), resolved
//! once per process from an explicit declaration into an
//! [`autogenesis_core::source_context::SourceContext`]. The process never
//! infers it from its start directory's ancestors, its executable's
//! location, ambient Git or a path embedded at build time, and it never
//! switches it afterwards (concurrent tests that need another context build
//! one with the pure API and pass it explicitly).
//!
//! - **Controller checkout** (the shipped binary, role `ControllerCheckout`):
//!   the sealed descriptor handed over at descriptor 197 when
//!   `KAGIROI_SOURCE_CONTEXT` (`fd:197,sha256:<hex>`) is present, verified
//!   and used alone; otherwise the legacy start directory: the exact
//!   directory the process was started in (the broker starts every flight
//!   child in the checkout it verified), which must itself be a canonical
//!   checkout with `.git`. The broker entry lock is not required: a lock that
//!   exists must be readable and name that directory, a lock whose presence
//!   cannot be determined refuses, an absent lock is accepted. That route is
//!   retained for its current callers until each passes a descriptor
//!   (deletion: #239 K3-2e): since K3-2b the broker issues one to a flight
//!   child that is this checkout's prebuilt xtask or controller or a
//!   `cargo run` of either (`cargo xt` included); the controller reissues a descriptor
//!   for its verified xtask worker. The Wayland artifact collectors reissue
//!   their same-executable descriptor. The remaining xtask self-launches and
//!   gate Cargo children use this route until they have their own handoff; it is
//!   `acceptance_eligible=false`. A run-time `CARGO_MANIFEST_DIR` is never a
//!   declaration here: an outer cargo leaks it into every descendant.
//! - **Test source view** (xtask's own unit tests, role `TestSourceView`):
//!   the sealed descriptor when present (a run-time `CARGO_MANIFEST_DIR` next
//!   to it must agree); otherwise the cargo test declaration: the run-time
//!   `CARGO_MANIFEST_DIR` cargo gives a test it runs in the workspace it built
//!   it in. The compile-time value is only compared with it (a test executable
//!   run elsewhere than where it was built needs a descriptor); it is never
//!   opened. Neither: `source_context_missing`. A gitless tree (the isolated
//!   candidate copy) is a test source view of its own; nothing climbs into the
//!   lane checkout that holds it.
//!
//! The shipped binary resolves its context once, at its entry
//! ([`resolve_at_entry`], the first statement of `main` of xtask and of
//! `run` of the development controller, before a runtime or any thread
//! exists), through `source_context::entry::resolve_at_process_entry`. A
//! handoff refusal stops the process there, before any command is
//! dispatched; on success the handoff variable leaves the process
//! environment, so a process it starts never inherits a handoff addressed
//! to this one (#239 K3-2b). Every later use reads that result; a use
//! without it is `source_context_entry_unresolved`.
//!
//! What the tool includes at build time (`include_str!` of support contracts
//! and source facts) is a compile input, bound by the tool's build identity;
//! it is not a path into the build checkout.
use autogenesis_core::source_context::{self as context, SourceContext, SourceContextError};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The role of this process's context.
#[cfg(not(test))]
pub(crate) type ProcessRole = context::ControllerCheckout;
#[cfg(test)]
pub(crate) type ProcessRole = context::TestSourceView;

/// The running executable, only to compare its digest with the descriptor's
/// expected compile input.
#[cfg(not(test))]
fn running_executable() -> Result<PathBuf, SourceContextError> {
    std::env::current_exe().map_err(|error| {
        SourceContextError::new(
            context::ErrorCode::CompileInputMismatch,
            format!("running executable unavailable:{error}"),
        )
    })
}

/// The retained legacy route of the shipped binary: the exact start
/// directory, used only when no handoff was given.
#[cfg(not(test))]
fn resolve_legacy() -> Result<SourceContext<ProcessRole>, SourceContextError> {
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|error| {
            SourceContextError::new(
                context::ErrorCode::LegacyStartDirectoryNotCheckout,
                format!("start directory unavailable:{error}"),
            )
        })?;
    context::resolve_legacy_start_directory(&cwd)
}

/// The package's place in its workspace (this file is also compiled into
/// the development controller).
#[cfg(test)]
fn package_dir() -> &'static str {
    match env!("CARGO_PKG_NAME") {
        "xtask" => "xtask",
        "kagiroi_dev_controller" => "tools/kagiroi_dev_controller",
        _ => "",
    }
}

#[cfg(test)]
fn resolve_process() -> Result<SourceContext<ProcessRole>, SourceContextError> {
    context::resolve_test_executor(env!("CARGO_MANIFEST_DIR"), package_dir())
}

/// The entry resolution of the shipped binary (see the module
/// documentation).
#[cfg(not(test))]
static ENTRY: OnceLock<Result<SourceContext<ProcessRole>, String>> = OnceLock::new();

/// A use of the context before (or without) [`resolve_at_entry`].
#[cfg(not(test))]
const ENTRY_UNRESOLVED: &str = "source_context_entry_unresolved:the process context is resolved only at the process entry (resolve_at_entry, the first statement of main)";

/// Resolves the context of the shipped binary at its entry and removes the
/// handoff variable from its environment (`resolve_at_process_entry`).
/// Call it as the first statement of `main` (the controller: of `run`) and
/// stop the process on `Err` before any command is dispatched: a handed-over
/// descriptor that does not verify, a launch grant at this consumer, or more
/// than one thread while a descriptor is handed over. Without a handoff the
/// process resolves its own declaration (the retained legacy start
/// directory); a refusal of that route is kept for the commands that use a
/// context, as before #239 K3-2b (it is not a handoff refusal). There is no
/// command that runs after a handoff refusal. Later calls change nothing.
#[cfg(not(test))]
pub(crate) fn resolve_at_entry() -> Result<(), String> {
    if let Some(entry) = ENTRY.get() {
        return entry.as_ref().map(|_| ()).map_err(Clone::clone);
    }
    // SAFETY: the binary calls this at entry, before there is any Rust owner
    // for the inherited descriptor. Later calls use the value cached above.
    let entry = unsafe {
        context::entry::resolve_at_process_entry(|file, digest| {
            SourceContext::from_descriptor_file(file, digest, &running_executable()?)
        })
    };
    let (stored, result) = match entry {
        Ok(context::entry::Entry::Handed(context)) => (Ok(context), Ok(())),
        Ok(context::entry::Entry::NoHandoff) => {
            (resolve_legacy().map_err(|error| error.to_string()), Ok(()))
        }
        Err(error) => (Err(error.to_string()), Err(error.to_string())),
    };
    let _ = ENTRY.set(stored);
    result
}

/// The context of this process, resolved once at its entry.
#[cfg(not(test))]
pub(crate) fn context() -> Result<&'static SourceContext<ProcessRole>, &'static str> {
    ENTRY
        .get()
        .ok_or(ENTRY_UNRESOLVED)?
        .as_ref()
        .map_err(String::as_str)
}

/// The context of this test executor, resolved once when first used (a test
/// executable never runs `main`; the harness has threads of its own, and no
/// descriptor is issued to a test executable before #239 K3-2c/K3-2d).
#[cfg(test)]
pub(crate) fn context() -> Result<&'static SourceContext<ProcessRole>, &'static str> {
    static CONTEXT: OnceLock<Result<SourceContext<ProcessRole>, String>> = OnceLock::new();
    CONTEXT
        .get_or_init(|| resolve_process().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(String::as_str)
}

/// The root of this process's context.
pub(crate) fn current() -> Result<&'static Path, &'static str> {
    context().map(SourceContext::root)
}

/// Bind a boundary-policy read to the observed identity as well as its path.
pub(crate) fn checked_root_of<R: context::Role>(
    declared: &SourceContext<R>,
) -> Result<PathBuf, String> {
    declared
        .revalidate_root()
        .map_err(|error| error.to_string())?;
    Ok(declared.root().to_owned())
}

pub(crate) fn declared_boundary_root() -> Result<PathBuf, String> {
    checked_root_of(context().map_err(str::to_owned)?)
}

/// The test source view this test executor declared (see the module
/// documentation); a test that reads its tree calls this instead of using
/// the build-time `CARGO_MANIFEST_DIR`.
#[cfg(test)]
pub(crate) fn test_source_context() -> &'static SourceContext<ProcessRole> {
    context().unwrap_or_else(|error| panic!("XTASK_TEST_SOURCE_CONTEXT_UNRESOLVED: {error}"))
}

/// The root of [`test_source_context`].
#[cfg(test)]
pub(crate) fn test_source_root() -> &'static Path {
    test_source_context().root()
}

#[cfg(test)]
#[path = "workspace_context_tests.rs"]
mod tests;
