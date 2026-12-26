//! The VM command inside the guest owner machinery. The session binds every
//! producer and input into the action identity; the shared guest prebound,
//! launch and terminal records hold the custody. An unknown controller wait or
//! a successful exit with invalid same-run evidence keeps the original Active;
//! only an observed controller failure is published, and only as a failure.
use super::guest::{Guest, Projection};
use super::*;
use crate::containerization_projection::{self as projection, Session};
use crate::native_guest::{
    containerization_runtime, failure,
    guest_evidence::{self, Owner},
    owner_failure, owner_lost, owner_success,
    prebound::Frozen,
    terminal,
    workload::Workload,
};
use crate::protected_data as data;
use std::io;

fn invalid() -> io::Error {
    data::invalid("native_containerization_flight_fence_changed")
}

/// The outer bound of the VM command.
pub(super) const OUTER_TIMEOUT_SECS: u64 = 900;

impl Flight<'_> {
    fn contained_context<T>(&self, body: impl FnOnce(&ActiveContext<'_>) -> T) -> T {
        let (replacement, ids) = self.active_context();
        let context = ActiveContext {
            roots: self.roots(),
            native_platform: &self.req.native_platform,
            replacement_contract: &replacement,
            class_ids: &ids,
        };
        body(&context)
    }

    pub(super) fn contained_prepare(&mut self) -> Result<(), End> {
        let command = match projection::Command::from_admitted(&self.req.class, &self.req.command) {
            Ok(command) => command,
            Err(_) => {
                return Err(
                    self.preexec_rejection("containerization_lifecycle_command_shape_invalid")
                );
            }
        };
        if self.req.timeout_secs != Some(OUTER_TIMEOUT_SECS) {
            return Err(self.preexec_rejection("containerization_lifecycle_timeout_invalid"));
        }
        let deadline = hostproc::monotonic_ms().saturating_add(300_000);
        let repo = self.req.repo_root.clone();
        let source = self.req.source_before.clone();
        let prepared = self.contained_context(|context| {
            Session::prepare(&repo, &source, command, context, &self.req.git, deadline)
        });
        match prepared {
            Ok(session) => {
                self.guest = Some(Guest::new(Projection::Containerization(Box::new(session))));
                Ok(())
            }
            Err(rejection) => Err(self.preexec_rejection(rejection.reason())),
        }
    }

    /// Success closes only with a clean controller wait, the original source
    /// and inputs, and the complete same-run evidence.
    pub(super) fn contained_success(
        &mut self,
        run: &supervise::Supervised,
    ) -> io::Result<(PathBuf, String)> {
        if !run.spawned
            || run.exit_code != 0
            || run.timed_out
            || run.interrupted_by.is_some()
            || run.exited.is_none()
        {
            return Err(invalid());
        }
        let interrupt = self.req.interrupt;
        let git = &self.req.git;
        let guest = self.guest.as_mut().ok_or_else(invalid)?;
        guest.active_fence()?;
        let deadline = guest.deadlines.start_completion(hostproc::monotonic_ms())?;
        let Guest {
            projection: guest_projection,
            frozen,
            launch,
            active,
            successful: closed,
            ..
        } = guest;
        let Projection::Containerization(session) = &*guest_projection else {
            return Err(invalid());
        };
        let frozen = frozen.as_ref().ok_or_else(invalid)?;
        let launch = launch.as_ref().ok_or_else(invalid)?;
        session.unchanged(git, deadline)?;
        let projection = session.value().ok_or_else(invalid)?.clone();
        let owner = Owner::of(frozen)?;
        let expected = owner.expected(frozen, &projection)?;
        let runtime = containerization_runtime::Runtime::verify(&expected, deadline)?;
        let runtime = guest_evidence::Runtime::Containerization(runtime);
        let original = active.as_ref().ok_or_else(invalid)?;
        let successful =
            terminal::publish_success(frozen, launch, run, &runtime, deadline, || {
                if !original.unchanged() || interrupt.load(Ordering::SeqCst) != 0 {
                    return Err(invalid());
                }
                session.effect_fence(git, deadline)
            })?;
        let result = (
            successful.blob().path.clone(),
            successful.blob().digest.clone(),
        );
        *closed = Some(successful);
        self.guest.as_ref().ok_or_else(invalid)?.active_fence()?;
        Ok(result)
    }

    /// A controller failure (non-zero exit, timeout or managed signal) after
    /// an observed wait and complete session cleanup. The runner's own stop
    /// receipt is held when present; its absence is recorded, never inferred.
    pub(super) fn contained_failure(
        &mut self,
        run: &supervise::Supervised,
    ) -> io::Result<(PathBuf, String)> {
        let interrupt = self.req.interrupt;
        let git = &self.req.git;
        let guest = self.guest.as_mut().ok_or_else(invalid)?;
        guest.active_fence()?;
        let deadline = guest.deadlines.start_completion(hostproc::monotonic_ms())?;
        let Guest {
            projection: guest_projection,
            frozen,
            launch,
            active,
            failed: closed,
            ..
        } = guest;
        let Projection::Containerization(session) = &*guest_projection else {
            return Err(invalid());
        };
        let frozen = frozen.as_ref().ok_or_else(invalid)?;
        let launch = launch.as_ref().ok_or_else(invalid)?;
        session.unchanged(git, deadline)?;
        let projection = session.value().ok_or_else(invalid)?.clone();
        let stopped = failure::GuestStop::Receipt(guest_evidence::Stopped::read(
            frozen,
            &projection,
            deadline,
        )?);
        let original = active.as_ref().ok_or_else(invalid)?;
        let signal = run.interrupted_by;
        let failed = failure::publish_failure(frozen, launch, run, &stopped, deadline, || {
            // A managed signal is the observed cause of this failure; any
            // other pending interruption still stops the publication.
            let pending = interrupt.load(Ordering::SeqCst);
            if !original.unchanged() || (pending != 0 && Some(pending) != signal) {
                return Err(invalid());
            }
            session.effect_fence(git, deadline)
        })?;
        let result = (failed.blob().path.clone(), failed.blob().digest.clone());
        *closed = Some(failed);
        self.guest.as_ref().ok_or_else(invalid)?.active_fence()?;
        Ok(result)
    }

    /// Typed diagnostic of a controller outcome that could not be closed
    /// (`closure` is "success" or "failure"); the original Active is kept and
    /// nothing is replayed. Never an acceptance input.
    pub(super) fn contained_rejection(
        &mut self,
        closure: &str,
        error: &io::Error,
        run: &supervise::Supervised,
    ) {
        let value = json!({"schema":"kagiroi.build_broker.native_containerization_closure_rejection.v1",
            "contract":"NativeContainerizationClosureRejectionV1","closure":closure,"action_id":self.action(),
            "lease_epoch":self.lease_epoch,"owner_nonce":self.owner_nonce,"detail":error.to_string(),
            "controller":{"spawned":run.spawned,"exit_code":run.exit_code,"timed_out":run.timed_out,
                "interrupted_by":run.interrupted_by,"exit_observed":run.exited.is_some(),
                "surviving_members":run.surviving_members,"cleanup_error":run.cleanup_error,
                "session_members_terminated":run.session_members_terminated},
            "active_retained":true,"workload_replayed":false,"blocked":true,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let path = fsio::reserve_receipt_path(
            &self.roots().receipts,
            &self.action(),
            std::process::id(),
            self.lease_epoch,
            &self.owner_nonce,
        )
        .and_then(|path| {
            fsio::publish_receipt(&path, &data::encode(&value))?;
            Ok(path)
        });
        if let Ok(path) = path {
            self.evidence_line(&path);
        }
    }

    pub(super) fn contained_is(&self) -> bool {
        matches!(
            self.guest.as_ref().map(|g| &g.projection),
            Some(Projection::Containerization(_))
        )
    }

    /// The exact original success or failure chain of a VM owner. Anything else stays with its Active.
    pub(super) fn contained_owner_verdict(
        active: &Active,
        roots: &StateRoots,
        deadline: u64,
    ) -> Result<OwnerVerdict, bool> {
        let success = if active.nlink == 2 {
            owner_success::Chain::open_linked_retirement(active, roots, deadline)
        } else {
            owner_success::Chain::open(active, deadline)
        };
        if let Ok(chain) = success {
            let result = chain.result().json().map_err(|_| false)?;
            if result["command"] != active.value["result_seed"]["command"] {
                return Err(false);
            }
            chain.check(deadline).map_err(|_| false)?;
            return Ok(OwnerVerdict {
                status: "done".into(),
                blocked: false,
                reason: "not_applicable".into(),
                exit_code: 0,
                terminal_path: active.terminal_path.clone(),
                terminal_digest: chain.terminal().digest.clone(),
                snapshot_digest: chain.adoption_digest(),
                generation: active.generation.clone(),
                capture: CaptureJson::default(),
                docgen: None,
                devcycle: None,
                source_stable: true,
                guest_runtime: Some(chain.runtime().clone()),
            });
        }
        if let Ok(lost) = owner_lost::Chain::open(active, deadline) {
            lost.check(deadline).map_err(|_| false)?;
            let frozen = Frozen::read(active).map_err(|_| false)?;
            let projection = data::Blob::read(
                &crate::native_guest::resources::projection_path(&frozen),
                fsio::MAX_RECEIPT_BYTES,
                Some(0o600),
            )
            .and_then(|b| b.json())
            .map_err(|_| false)?;
            return Ok(OwnerVerdict {
                status: "awaiting_review".into(),
                blocked: true,
                reason: owner_lost::REASON.into(),
                exit_code: owner_lost::EXIT,
                terminal_path: active.terminal_path.clone(),
                terminal_digest: lost.terminal_digest().into(),
                snapshot_digest: lost.adoption_digest().into(),
                generation: active.generation.clone(),
                capture: CaptureJson::default(),
                docgen: None,
                devcycle: None,
                source_stable: true,
                guest_runtime: Some(projection),
            });
        }
        if active.nlink != 1 {
            return Err(false);
        }
        let chain = owner_failure::Chain::open(active, deadline).map_err(|_| false)?;
        let result = chain.result().json().map_err(|_| false)?;
        if result["command"] != active.value["result_seed"]["command"] {
            return Err(false);
        }
        chain.check(deadline).map_err(|_| false)?;
        Ok(OwnerVerdict {
            status: "awaiting_review".into(),
            blocked: true,
            reason: chain.failure().reason().into(),
            exit_code: chain.failure().exit_code(),
            terminal_path: active.terminal_path.clone(),
            terminal_digest: chain.terminal().digest.clone(),
            snapshot_digest: chain.adoption_digest(),
            generation: active.generation.clone(),
            capture: CaptureJson::default(),
            docgen: None,
            devcycle: None,
            source_stable: true,
            guest_runtime: Some(chain.projection().map_err(|_| false)?),
        })
    }

    /// Failure-only closure of a stopped owner after its signed launch:
    /// never a replay, never a signal (`native_guest::owner_lost`).
    pub(super) fn contained_close_owner_lost(active: &Active) -> io::Result<()> {
        let deadline = hostproc::monotonic_ms().saturating_add(300_000);
        owner_lost::close(active, deadline)
    }

    /// Family recognition only: the original frozen prebound must name the VM
    /// workload and its frozen projection must validate.
    pub(super) fn supported_contained(active: &Active) -> bool {
        let checked = || -> io::Result<()> {
            let frozen = Frozen::read(active)?;
            if frozen.workload() != Workload::Containerization(projection::MODE) {
                return Err(invalid());
            }
            let record = data::Blob::read(
                &crate::native_guest::resources::projection_path(&frozen),
                fsio::MAX_RECEIPT_BYTES,
                Some(0o600),
            )?;
            let value = record.json()?;
            if record.digest != frozen.projection_record_digest()
                || record.bytes != data::encode(&value)
            {
                return Err(invalid());
            }
            projection::session::validate_projection(&value, &active.generation)?;
            if !record.unchanged() || !frozen.unchanged() {
                return Err(invalid());
            }
            Ok(())
        };
        checked().is_ok()
    }
}
