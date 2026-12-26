//! The diagnostic `execution.publication_failure_v1` of a native owner whose
//! publication chain failed (policy deviation
//! `native-publication-failure-diagnostic`, Issue #304).
//!
//! It names the owner-chain step that failed, the innermost traced check of
//! that step, and the observed `io::Error` (kind, raw OS error and a bounded
//! message). It is rendered only into the owner's failure receipt, which the
//! request TerminalV2 already binds by digest; it never changes a status,
//! reason or exit code. No verdict, adoption, recovery, reader or acceptance
//! reads it, and its fixed flags are never proof.
//!
//! Attribution: every traced step calls `Trace::enter` before its first
//! fallible operation, so an error belongs to the last stage entered. The
//! owner's own fence records which of its three checks failed; a fence
//! failure after the last entered stage takes precedence.
use std::{cell::Cell, io};

/// Upper bound of the recorded reason, in bytes (cut at a char boundary).
pub const REASON_LIMIT: usize = 512;

macro_rules! closed_names {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant,)+ }
        impl $name {
            /// Every member, in declaration order (the closed set).
            pub const ALL: &'static [$name] = &[$($name::$variant,)+];
            pub fn name(self) -> &'static str {
                match self { $($name::$variant => $text,)+ }
            }
        }
    };
}

closed_names! {
    /// The owner-chain step (`Flight::publish_owner_chain`) that failed.
    Step {
        ResultPublish => "result_publish",
        PublicationPublish => "publication_publish",
        CaptureActiveRead => "capture_active_read",
        CaptureCommit => "capture_commit",
        DiagnosticRender => "diagnostic_render",
        DiagnosticPublish => "diagnostic_publish",
        TerminalPublish => "terminal_publish",
        // The chain failed at a point this record does not trace (before the
        // result publication, or after the TerminalV2 publication).
        Unattributed => "unattributed",
    }
}

closed_names! {
    /// The innermost traced check of a step.
    Stage {
        // A step without inner tracing (capture commit, ActiveV2 read,
        // diagnostic render, unattributed).
        NotApplicable => "not_applicable",
        // The owner's publication handle (`Flight::owner_publications`).
        OwnerPublications => "owner_publications",
        // The owner's fence, in its check order.
        FenceActiveOwner => "fence_active_owner",
        FenceGuestPublication => "fence_guest_publication",
        FenceCheckNamespace => "fence_check_namespace",
        // `Reserved::publish_owner`.
        ReservedBinding => "reserved_binding",
        ReservedSlots => "reserved_slots",
        // `Reserved::stage`.
        ReservedInput => "reserved_input",
        ReservedView => "reserved_view",
        ReservedDescriptor => "reserved_descriptor",
        ReservedPrefix => "reserved_prefix",
        ReservedSeek => "reserved_seek",
        ReservedChunkView => "reserved_chunk_view",
        ReservedChunkWrite => "reserved_chunk_write",
        ReservedChunkReread => "reserved_chunk_reread",
        ReservedSync => "reserved_sync",
        ReservedLinkView => "reserved_link_view",
        ReservedLink => "reserved_link",
        ReservedLinkSync => "reserved_link_sync",
        ReservedLinkedBytes => "reserved_linked_bytes",
        ReservedRetireView => "reserved_retire_view",
        ReservedRetire => "reserved_retire",
        ReservedRetireSync => "reserved_retire_sync",
        ReservedPublishedBytes => "reserved_published_bytes",
        // The reservation checks inside the `Fixed::publish` fence.
        ReservedFixedInspect => "reserved_fixed_inspect",
        ReservedFixedDescriptor => "reserved_fixed_descriptor",
        ReservedFixedBytes => "reserved_fixed_bytes",
        // `Fixed::owner` and `Fixed::publish`.
        FixedOwner => "fixed_owner",
        FixedInput => "fixed_input",
        FixedTopology => "fixed_topology",
        FixedForeign => "fixed_foreign",
        FixedWriteCreate => "fixed_write_create",
        FixedWriteBytes => "fixed_write_bytes",
        FixedWriteSync => "fixed_write_sync",
        FixedRename => "fixed_rename",
        FixedRenameSync => "fixed_rename_sync",
        FixedWriteRetire => "fixed_write_retire",
        FixedWriteRetireSync => "fixed_write_retire_sync",
        FixedStageLink => "fixed_stage_link",
        FixedStageLinkSync => "fixed_stage_link_sync",
        FixedStageRetire => "fixed_stage_retire",
        FixedStageRetireSync => "fixed_stage_retire_sync",
        FixedDestinationSync => "fixed_destination_sync",
        FixedFinalRead => "fixed_final_read",
        FixedFinalCompare => "fixed_final_compare",
    }
}

/// The stage callback a traced publication calls before each step. An
/// observer returns `Ok`; only a test fault hook returns `Err`.
pub type TraceFn<'a> = &'a dyn Fn(Stage) -> io::Result<()>;

/// The stage observer of one publication. Entering a stage clears an
/// earlier fence failure, so a fence failure is attributed only when it is
/// the most recent event.
#[derive(Debug)]
pub struct Trace {
    last: Cell<Stage>,
    fence: Cell<Option<Stage>>,
}

impl Default for Trace {
    fn default() -> Self {
        Self {
            last: Cell::new(Stage::OwnerPublications),
            fence: Cell::new(None),
        }
    }
}

impl Trace {
    pub fn enter(&self, stage: Stage) {
        self.fence.set(None);
        self.last.set(stage);
    }
    pub fn fence_failed(&self, stage: Stage) {
        self.fence.set(Some(stage));
    }
    pub fn stage(&self) -> Stage {
        self.fence.get().unwrap_or(self.last.get())
    }
}

/// A publication error with the stage it was attributed to.
#[derive(Debug)]
pub struct Staged {
    pub stage: Stage,
    pub error: io::Error,
}

/// One recorded owner-chain failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationFailure {
    pub step: Step,
    pub stage: Stage,
    /// `format!("{:?}", io::Error::kind())`; `None` when unattributed.
    pub io_kind: Option<String>,
    pub raw_os_error: Option<i32>,
    pub reason: String,
    pub reason_truncated: bool,
}

impl PublicationFailure {
    pub fn observed(step: Step, stage: Stage, error: &io::Error) -> Self {
        let (reason, reason_truncated) = bounded(&error.to_string());
        Self {
            step,
            stage,
            io_kind: Some(format!("{:?}", error.kind())),
            raw_os_error: error.raw_os_error(),
            reason,
            reason_truncated,
        }
    }
    /// A chain failure without a traced step: recorded as such, never
    /// omitted and never given a guessed step.
    pub fn unattributed() -> Self {
        Self {
            step: Step::Unattributed,
            stage: Stage::NotApplicable,
            io_kind: None,
            raw_os_error: None,
            reason: String::new(),
            reason_truncated: false,
        }
    }
    /// The canonical JSON object (sorted keys).
    pub fn json(&self) -> String {
        let text = |value: &str| serde_json::to_string(value).expect("string encodes");
        format!(
            "{{\"acceptance_eligible\":false,\"io_kind\":{},\"raw_os_error\":{},\"reason\":{},\"reason_truncated\":{},\"release_proof\":false,\"role\":\"diagnostic_fallback\",\"stage\":\"{}\",\"step\":\"{}\"}}",
            self.io_kind.as_deref().map_or_else(|| "null".into(), text),
            self.raw_os_error
                .map_or_else(|| "null".into(), |code| code.to_string()),
            text(&self.reason),
            self.reason_truncated,
            self.stage.name(),
            self.step.name()
        )
    }
}

fn bounded(reason: &str) -> (String, bool) {
    if reason.len() <= REASON_LIMIT {
        return (reason.to_string(), false);
    }
    let mut end = REASON_LIMIT;
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    (reason[..end].to_string(), true)
}

/// Fault injection for the owner publication of an in-process flight,
/// confined to the test thread. It never changes production behavior.
#[cfg(test)]
pub(crate) mod test_hook {
    use super::*;
    thread_local! {
        static AT: Cell<Option<(&'static str, Stage)>> = const { Cell::new(None) };
    }
    pub(crate) struct Guard;
    pub(crate) fn set(stem: &'static str, stage: Stage) -> Guard {
        AT.with(|at| {
            assert!(at.get().is_none());
            at.set(Some((stem, stage)));
        });
        Guard
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            AT.with(|at| at.set(None));
        }
    }
    /// Fails once, at the armed stem and stage.
    pub(crate) fn check(stem: &str, stage: Stage) -> io::Result<()> {
        AT.with(|at| match at.get() {
            Some((armed, armed_stage)) if armed == stem && armed_stage == stage => {
                at.set(None);
                Err(io::Error::other(format!(
                    "injected_publication_fault:{}",
                    stage.name()
                )))
            }
            _ => Ok(()),
        })
    }
    pub(crate) fn armed() -> bool {
        AT.with(|at| at.get().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn the_step_and_stage_sets_are_closed_and_named_once() {
        for names in [
            Step::ALL.iter().map(|s| s.name()).collect::<Vec<_>>(),
            Stage::ALL.iter().map(|s| s.name()).collect::<Vec<_>>(),
        ] {
            let unique: std::collections::BTreeSet<_> = names.iter().collect();
            assert_eq!(unique.len(), names.len(), "{names:?}");
            assert!(names.iter().all(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c == b'_' || c.is_ascii_digit())
            }));
        }
    }

    #[test]
    fn the_record_keeps_its_fixed_flags_kind_errno_and_a_bounded_reason() {
        let error = io::Error::from_raw_os_error(libc::EIO);
        let record =
            PublicationFailure::observed(Step::DiagnosticPublish, Stage::FixedRenameSync, &error);
        let value: Value = serde_json::from_str(&record.json()).unwrap();
        assert_eq!(
            value,
            json!({"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
                "step":"diagnostic_publish","stage":"fixed_rename_sync","io_kind":format!("{:?}", error.kind()),
                "raw_os_error":libc::EIO,"reason":error.to_string(),"reason_truncated":false})
        );
        assert_eq!(
            record.json(),
            crate::fsio::canonical_json(&value),
            "rendered canonically"
        );
        let long = io::Error::other(format!("{}\u{3042}tail", "x".repeat(REASON_LIMIT - 1)));
        let record =
            PublicationFailure::observed(Step::ResultPublish, Stage::FenceCheckNamespace, &long);
        assert!(record.reason_truncated);
        assert_eq!(record.reason, "x".repeat(REASON_LIMIT - 1));
        let value: Value = serde_json::from_str(&record.json()).unwrap();
        assert_eq!(value["raw_os_error"], Value::Null);
        assert_eq!(value["reason_truncated"], true);
        let unattributed: Value =
            serde_json::from_str(&PublicationFailure::unattributed().json()).unwrap();
        assert_eq!(unattributed["step"], "unattributed");
        assert_eq!(unattributed["stage"], "not_applicable");
        assert_eq!(unattributed["io_kind"], Value::Null);
        assert_eq!(unattributed["acceptance_eligible"], false);
    }

    #[test]
    fn a_fence_failure_counts_only_until_the_next_stage() {
        let trace = Trace::default();
        trace.enter(Stage::ReservedView);
        trace.fence_failed(Stage::FenceCheckNamespace);
        assert_eq!(trace.stage(), Stage::FenceCheckNamespace);
        trace.enter(Stage::ReservedLink);
        assert_eq!(trace.stage(), Stage::ReservedLink);
    }
}
