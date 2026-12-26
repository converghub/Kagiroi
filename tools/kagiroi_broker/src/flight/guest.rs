//! Dedicated no-auth QEMU state within the existing scheduler and guard.
//! Pre-exec admits only the fixed no-auth shapes (policy
//! flight.implemented_qemu_guest_workloads). A real controller wait closes as
//! success or as a typed failure with its stopped-guest receipt; unknown guest
//! outcomes retain the original Active and records, and a stopped owner is
//! closed only by the dedicated recovery. Generic POSIX cleanup is never
//! substituted.
use super::*;
use crate::native_guest::{
    diagnostic,
    failure::{self, Failed, GuestStop},
    forward, guest_evidence,
    launch::Launch,
    owner_failure, owner_success,
    prebound::{self, Frozen},
    qemu_projection,
    qemu_runtime::Runtime,
    qemu_stopped::Stopped,
    recovery,
    terminal::{self, Successful},
    workload::Workload,
};
use crate::protected_data as data;
use std::io;

fn invalid() -> io::Error {
    data::invalid("native_guest_flight_original_fence_changed")
}

const OBSERVATION_BUDGET_MS: u64 = 300_000;
/// The bash reason for a failed fixed no-auth projection (its contract value
/// is invalid and carries no projection_digest).
const PROJECTION_REJECTED: &str = "qemu_guest_contained_projection_digest_invalid";

/// A phase starts once. Repeated checks, including failed checks, cannot
/// replenish its allowance. The Session separately latches input failure.
pub(super) struct Deadlines {
    prepare: u64,
    admission: Option<u64>,
    completion: Option<u64>,
}
impl Deadlines {
    pub(super) fn new(now: u64) -> Self {
        Self {
            prepare: now.saturating_add(OBSERVATION_BUDGET_MS),
            admission: None,
            completion: None,
        }
    }
    fn start_admission(&mut self, now: u64) -> io::Result<u64> {
        if self.admission.is_some() || self.completion.is_some() {
            return Err(invalid());
        }
        let until = now.saturating_add(OBSERVATION_BUDGET_MS);
        self.admission = Some(until);
        Ok(until)
    }
    pub(super) fn start_completion(&mut self, now: u64) -> io::Result<u64> {
        if self.admission.is_none() {
            return Err(invalid());
        }
        let until = *self
            .completion
            .get_or_insert_with(|| now.saturating_add(OBSERVATION_BUDGET_MS));
        if now >= until {
            return Err(invalid());
        }
        Ok(until)
    }
    pub(super) fn observation(&self) -> u64 {
        self.completion.or(self.admission).unwrap_or(self.prepare)
    }
    pub(super) fn publication(&self) -> io::Result<u64> {
        self.completion.ok_or_else(invalid)
    }
}

/// The class-selected projection. QEMU keeps its existing session; the
/// native Containerization entries use the C2b session (`flight/contained`).
pub(super) enum Projection {
    Qemu(Box<qemu_projection::Session>),
    Containerization(Box<crate::containerization_projection::Session>),
}
impl Projection {
    pub(super) fn value(&self) -> Option<&Value> {
        match self {
            Self::Qemu(v) => v.value(),
            Self::Containerization(v) => v.value(),
        }
    }
    pub(super) fn workload(&self) -> Workload {
        match self {
            Self::Qemu(v) => Workload::QemuHvf(v.selection().workload()),
            Self::Containerization(_) => {
                Workload::Containerization(crate::containerization_projection::MODE)
            }
        }
    }
    pub(super) fn unchanged(&self, git: &Git, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.unchanged(git, deadline),
            Self::Containerization(v) => v.unchanged(git, deadline),
        }
    }
    pub(super) fn effect_fence(&self, git: &Git, deadline: u64) -> io::Result<()> {
        match self {
            Self::Qemu(v) => v.effect_fence(git, deadline),
            Self::Containerization(v) => v.effect_fence(git, deadline),
        }
    }
    pub(super) fn invocation_digest(
        &self,
        input: &crate::identity::Invocation<'_>,
    ) -> io::Result<String> {
        match self {
            Self::Qemu(v) => v.invocation_digest(input),
            Self::Containerization(v) => v.invocation_digest(input),
        }
    }
    fn qemu(&self) -> io::Result<&qemu_projection::Session> {
        match self {
            Self::Qemu(v) => Ok(v),
            Self::Containerization(_) => Err(invalid()),
        }
    }
    fn qemu_mut(&mut self) -> io::Result<&mut qemu_projection::Session> {
        match self {
            Self::Qemu(v) => Ok(v),
            Self::Containerization(_) => Err(invalid()),
        }
    }
}

pub(super) struct Guest {
    pub(super) projection: Projection,
    pub(super) adopted_runtime: Option<Value>,
    pub(super) prepared: Option<prebound::writer::Prepared>,
    pub(super) active: Option<data::HeldBlob>,
    pub(super) frozen: Option<Frozen>,
    pub(super) launch: Option<Launch>,
    pub(super) successful: Option<Successful>,
    pub(super) failed: Option<Failed>,
    pub(super) deadlines: Deadlines,
}

impl Guest {
    pub(super) fn active_fence(&self) -> io::Result<()> {
        if self.active.as_ref().is_none_or(|v| !v.unchanged()) {
            return Err(invalid());
        }
        self.prepared.as_ref().ok_or_else(invalid)?.check()?;
        if !self.frozen.as_ref().ok_or_else(invalid)?.unchanged() {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn publications(&self) -> io::Result<&crate::reserved_publication::Owner> {
        Ok(self.prepared.as_ref().ok_or_else(invalid)?.publications())
    }
}

impl Flight<'_> {
    /// Match the existing no-auth fixed-workload `env -i` arm. None of the
    /// caller PATH/HOME/loader settings or similarly named context survives.
    pub(super) fn guest_child_environment(&mut self) {
        let Some(guest) = &self.guest else {
            return;
        };
        let mut env: Env = [
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/var/empty"),
            ("TMPDIR", "/tmp"),
            ("LC_ALL", "C"),
        ]
        .into_iter()
        .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect();
        let action = self.action();
        let episode = identity::owner_episode_digest(&action, self.lease_epoch, &self.owner_nonce);
        env.extend(
            crate::cycle_orphan::child_environment(
                &self.req.class,
                &action,
                &episode,
                self.req.request_started_mono_ms,
                &self.ident().semantic_env_digest,
                &self.req.source_before,
            )
            .into_iter()
            .map(|(k, v)| (k.as_bytes().to_vec(), v.into_bytes())),
        );
        if let Projection::Qemu(projection) = &guest.projection {
            env.push((
                b"KAGIROI_BUILD_BROKER_GUEST_WORKLOAD_CONTRACT".to_vec(),
                projection.selection().contract().as_bytes().to_vec(),
            ));
        }
        for (key, value) in [
            (
                "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256",
                self.external["sha256"].as_str().unwrap_or(""),
            ),
            (
                "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH",
                // Only the boot archive in the checkout is a compile input.
                "",
            ),
        ] {
            env.push((key.as_bytes().to_vec(), value.as_bytes().to_vec()));
        }
        self.child_env = env;
    }

    pub(super) fn guest_prepare(&mut self) -> Result<(), End> {
        if self.req.class == "descendant-contained" {
            return self.contained_prepare();
        }
        if self.req.class != "qemu-guest-contained" {
            return Ok(());
        }
        let command = qemu_projection::Command::parse(
            &self.req.command,
            &self.req.class,
            self.req.timeout_secs.unwrap_or(0),
        )
        .map_err(|_| self.preexec_rejection("qemu_guest_contained_projection_invalid"))?;
        // bash renders every failed fixed-workload projection as the digest
        // check of its invalid contract value (no projection_digest).
        let Ok(projection) =
            qemu_projection::Session::new(&self.req.repo_root, &self.req.source_before, command)
        else {
            self.guest_rejected = Some(PROJECTION_REJECTED.into());
            return Ok(());
        };
        self.guest = Some(Guest::new(Projection::Qemu(Box::new(projection))));
        let roots = self.roots().clone();
        let deadline = self.guest.as_ref().unwrap().deadlines.prepare;
        let result = match self.guest.as_mut().unwrap().projection.qemu_mut() {
            Ok(session) => session,
            Err(_) => return Err(self.preexec_rejection("qemu_guest_contained_projection_invalid")),
        }
        .prepare(&self.req.git, &roots, deadline);
        // The failed session is retained; the request is rejected after its
        // identity, before any lease.
        if result.is_err() {
            self.guest_rejected = Some(PROJECTION_REJECTED.into());
        }
        Ok(())
    }

    pub(super) fn guest_receipt(&self, bytes: Vec<u8>) -> Vec<u8> {
        let Some(guest) = &self.guest else {
            return bytes;
        };
        let Some(projection) = guest.projection.value() else {
            return bytes;
        };
        // Input bytes are our infallible evidence renderer, not an external
        // record. This only binds a previously verified retained projection.
        let mut value: Value = serde_json::from_slice(&bytes).expect("broker receipt renderer");
        let keys = crate::native_guest::observed_result_keys(guest.projection.workload());
        value["action_identity"][keys.digest] = projection["projection_digest"].clone();
        value["action_identity"][keys.in_identity] = json!(true);
        value["request_metadata"][keys.local_actual] = guest
            .adopted_runtime
            .as_ref()
            .unwrap_or_else(|| {
                guest
                    .successful
                    .as_ref()
                    .map_or(projection, |v| v.runtime().value())
            })
            .clone();
        if let Projection::Containerization(_) = &guest.projection {
            value["request_metadata"][keys.failure] = guest.failed.as_ref().map_or_else(
                || json!({"required":false,"contract":"not_applicable"}),
                Failed::binding,
            );
        } else if let Some(failed) = &guest.failed {
            // The failed owner keeps its original launched projection and
            // binds its typed failure; the capture is never upgraded.
            if let Some(launched) = guest
                .launch
                .as_ref()
                .and_then(|launch| launch.inputs().projection().json().ok())
            {
                value["request_metadata"]["qemu_guest_contained_local_actual"] = launched;
            }
            value["request_metadata"]["qemu_guest_consumer_failure"] = failed.binding();
        }
        data::encode(&value)
    }

    pub(super) fn guest_owner_prepare(&mut self) -> io::Result<()> {
        let Some(guest) = self.guest.as_mut() else {
            return Ok(());
        };
        let deadline = guest.deadlines.start_admission(hostproc::monotonic_ms())?;
        let guest = self.guest.as_ref().unwrap();
        let birth = hostproc::observe_detail(std::process::id() as i32).map_err(|_| invalid())?;
        if birth.start_token != format!("sha256:{}", self.owner_identity) {
            return Err(invalid());
        }
        let context = prebound::writer::Context {
            owner_root: &self.owner_root,
            action: &self.ident().action_id,
            epoch: self.lease_epoch,
            nonce: &self.owner_nonce,
            birth: &birth,
            source: &self.req.source_before,
            invocation: &self.ident().invocation_digest,
            semantic: &self.ident().semantic_env_digest,
            policy_digest: &self.req.loaded.sha256,
        };
        let owner_fence = || {
            if self.req.interrupt.load(Ordering::SeqCst) != 0 {
                return Err(invalid());
            }
            if fsio::lexists(&self.roots().active) {
                return Err(invalid());
            }
            Ok(())
        };
        let prepared = match &guest.projection {
            Projection::Qemu(projection) => prebound::writer::Prepared::qemu(
                &context,
                projection,
                &self.req.git,
                deadline,
                owner_fence,
            )?,
            Projection::Containerization(projection) => {
                prebound::writer::Prepared::containerization(
                    &context,
                    projection,
                    &self.req.git,
                    deadline,
                    owner_fence,
                )?
            }
        };
        self.guest.as_mut().unwrap().prepared = Some(prepared);
        Ok(())
    }

    pub(super) fn guest_bind_active(&mut self, active: &Active) -> io::Result<()> {
        let Some(guest) = &mut self.guest else {
            return Ok(());
        };
        let held = data::Blob::read(
            &self.roots.as_ref().ok_or_else(invalid)?.active,
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?
        .hold()?;
        if held.blob.bytes != active.payload || held.blob.digest != active.digest {
            return Err(invalid());
        }
        guest.frozen = Some(guest.prepared.as_ref().ok_or_else(invalid)?.bind(active)?);
        guest.active = Some(held);
        guest.active_fence()
    }

    pub(super) fn guest_launch(&mut self, birth: &hostproc::Observation) -> io::Result<()> {
        let guest = self.guest.as_mut().ok_or_else(invalid)?;
        guest.active_fence()?;
        let deadline = hostproc::monotonic_ms().saturating_add(supervise::LAUNCH_TIMEOUT_MS);
        let frozen = guest.frozen.as_ref().ok_or_else(invalid)?;
        let prepared = guest.prepared.as_mut().ok_or_else(invalid)?;
        let resources = prepared.resources(frozen)?;
        let original = guest.active.as_ref().ok_or_else(invalid)?;
        let fence = || {
            if !original.unchanged() || self.req.interrupt.load(Ordering::SeqCst) != 0 {
                return Err(invalid());
            }
            guest.projection.effect_fence(&self.req.git, deadline)
        };
        guest.launch = Some(prepared.launch(frozen, birth, &resources, fence)?);
        if let Projection::Containerization(session) = &guest.projection {
            session.mark_launched();
        }
        guest.active_fence()
    }

    pub(super) fn guest_success(
        &mut self,
        run: &supervise::Supervised,
    ) -> io::Result<(PathBuf, String)> {
        if matches!(
            self.guest.as_ref().map(|g| &g.projection),
            Some(Projection::Containerization(_))
        ) {
            return self.contained_success(run);
        }
        let guest = self.guest.as_mut().ok_or_else(invalid)?;
        guest.active_fence()?;
        let deadline = guest.deadlines.start_completion(hostproc::monotonic_ms())?;
        guest.projection.unchanged(&self.req.git, deadline)?;
        let projection = guest.projection.value().ok_or_else(invalid)?;
        let frozen = guest.frozen.as_ref().ok_or_else(invalid)?;
        let launch = guest.launch.as_ref().ok_or_else(invalid)?;
        let runtime = Runtime::open(
            guest.projection.qemu()?.selection(),
            projection,
            &self.req.source_before,
            &format!(
                "sha256:{}",
                self.identity.as_ref().ok_or_else(invalid)?.action_id
            ),
            &mut crate::protected_assets::Reader::default(),
            deadline,
        )?;
        let runtime = guest_evidence::Runtime::Qemu(runtime);
        let original = guest.active.as_ref().ok_or_else(invalid)?;
        let successful =
            terminal::publish_success(frozen, launch, run, &runtime, deadline, || {
                if !original.unchanged() || self.req.interrupt.load(Ordering::SeqCst) != 0 {
                    return Err(invalid());
                }
                guest.projection.effect_fence(&self.req.git, deadline)
            })?;
        let result = (
            successful.blob().path.clone(),
            successful.blob().digest.clone(),
        );
        guest.successful = Some(successful);
        guest.active_fence()?;
        Ok(result)
    }

    /// A real controller wait that did not succeed closes only with the
    /// separately retained stopped-guest receipt. A managed signal is the
    /// observed `run.interrupted_by`, so the fence then permits this known
    /// publication; no wait is inferred from the ambient flag.
    pub(super) fn guest_failure(
        &mut self,
        run: &supervise::Supervised,
    ) -> io::Result<(PathBuf, String)> {
        let action = format!(
            "sha256:{}",
            self.identity.as_ref().ok_or_else(invalid)?.action_id
        );
        let guest = self.guest.as_mut().ok_or_else(invalid)?;
        guest.active_fence()?;
        if guest.successful.is_some() || guest.failed.is_some() {
            return Err(invalid());
        }
        let deadline = guest.deadlines.start_completion(hostproc::monotonic_ms())?;
        let frozen = guest.frozen.as_ref().ok_or_else(invalid)?;
        let launch = guest.launch.as_ref().ok_or_else(invalid)?;
        let launched = launch.inputs().projection().json()?;
        // An existing receipt must validate; only its exact absence selects
        // the absent variant. Neither is inferred from the wait alone.
        let stopped = if fsio::lexists(&GuestStop::receipt_path(&launched)?) {
            GuestStop::Receipt(guest_evidence::Stopped::Qemu(Stopped::open(
                guest.projection.qemu()?.selection(),
                &launched,
                &self.req.source_before,
                &action,
                &mut crate::protected_assets::Reader::default(),
                deadline,
            )?))
        } else {
            GuestStop::absent(&launched, deadline)?
        };
        let original = guest.active.as_ref().ok_or_else(invalid)?;
        let managed = run.interrupted_by.is_some();
        let failed = failure::publish_failure(frozen, launch, run, &stopped, deadline, || {
            if !original.unchanged() || (!managed && self.req.interrupt.load(Ordering::SeqCst) != 0)
            {
                return Err(invalid());
            }
            guest.projection.effect_fence(&self.req.git, deadline)
        })?;
        let closed = (failed.blob().path.clone(), failed.blob().digest.clone());
        guest.failed = Some(failed);
        guest.active_fence()?;
        Ok(closed)
    }

    /// The typed failure facts, when this owner closed as a guest failure.
    pub(super) fn guest_failed_verdict(&self) -> Option<(&'static str, i32)> {
        let failed = self.guest.as_ref()?.failed.as_ref()?;
        Some((failed.reason(), failed.exit_code()))
    }

    pub(super) fn guest_diagnostic(&self) -> io::Result<Vec<u8>> {
        let guest = self.guest.as_ref().ok_or_else(invalid)?;
        guest.active_fence()?;
        diagnostic::render(
            guest.frozen.as_ref().ok_or_else(invalid)?,
            guest.launch.as_ref().ok_or_else(invalid)?,
            guest.successful.as_ref().ok_or_else(invalid)?,
            guest.deadlines.publication()?,
        )
    }

    /// Schema-specific dispatch: the original custody terminal selects the
    /// success or the failure reader; without one, only a complete stale
    /// owner recovery closure is readable. A failed check is never upgraded
    /// into another family (no success is inferred from a failed read).
    pub(super) fn guest_validate_owner(&self, active: &Active) -> Result<OwnerVerdict, bool> {
        let deadline = hostproc::monotonic_ms().saturating_add(OBSERVATION_BUDGET_MS);
        if active.execution_class == "descendant-contained" {
            return Self::contained_owner_verdict(active, self.roots(), deadline);
        }
        let linked = active.nlink == 2;
        let custody = prebound::terminal_path(&active.owner_evidence_root);
        // A stale owner closure binds (never replaces) an original custody,
        // so its recovery root selects the recovered reader first.
        let schema = if recovery::present(active) {
            GuestFamily::Recovered
        } else if fsio::lexists(&custody) {
            let blob = data::Blob::read(&custody, fsio::MAX_RECEIPT_BYTES, Some(0o600))
                .map_err(|_| false)?;
            let value = blob.json().map_err(|_| false)?;
            match value["schema"].as_str() {
                Some(terminal::SCHEMA) => GuestFamily::Success,
                Some(failure::SCHEMA) => GuestFamily::Failure,
                _ => return Err(false),
            }
        } else {
            return Err(false);
        };
        let verdict = |terminal: &data::Blob,
                       snapshot: String,
                       status: &str,
                       reason: &str,
                       exit_code: i32,
                       runtime: Option<Value>| OwnerVerdict {
            status: status.into(),
            blocked: status != "done",
            reason: reason.into(),
            exit_code,
            terminal_path: active.terminal_path.clone(),
            terminal_digest: terminal.digest.clone(),
            snapshot_digest: snapshot,
            generation: active.generation.clone(),
            capture: CaptureJson::default(),
            docgen: None,
            devcycle: None,
            source_stable: true,
            guest_runtime: runtime,
        };
        let (result, verdict) = match schema {
            GuestFamily::Success => {
                let chain = if linked {
                    owner_success::Chain::open_linked_retirement(active, self.roots(), deadline)
                } else {
                    owner_success::Chain::open(active, deadline)
                }
                .map_err(|_| false)?;
                let result = chain.result().json().map_err(|_| false)?;
                let verdict = verdict(
                    chain.terminal(),
                    chain.adoption_digest(),
                    "done",
                    "not_applicable",
                    0,
                    Some(chain.runtime().clone()),
                );
                chain.check(deadline).map_err(|_| false)?;
                (result, verdict)
            }
            GuestFamily::Failure => {
                let chain = if linked {
                    owner_failure::Chain::open_linked_retirement(active, self.roots(), deadline)
                } else {
                    owner_failure::Chain::open(active, deadline)
                }
                .map_err(|_| false)?;
                let result = chain.result().json().map_err(|_| false)?;
                let verdict = verdict(
                    chain.terminal(),
                    chain.adoption_digest(),
                    "awaiting_review",
                    chain.failure().reason(),
                    chain.failure().exit_code(),
                    None,
                );
                chain.check(deadline).map_err(|_| false)?;
                (result, verdict)
            }
            GuestFamily::Recovered => {
                let chain = if linked {
                    recovery::Chain::open_linked_retirement(active, self.roots(), deadline)
                } else {
                    recovery::Chain::open(active, deadline)
                }
                .map_err(|_| false)?;
                let result = chain.result().json().map_err(|_| false)?;
                let verdict = verdict(
                    chain.terminal(),
                    chain.adoption_digest(),
                    "awaiting_review",
                    recovery::REASON,
                    recovery::EXIT_CODE,
                    None,
                );
                chain.check(deadline).map_err(|_| false)?;
                (result, verdict)
            }
        };
        if result["command"] != active.value["result_seed"]["command"] {
            return Err(false);
        }
        Ok(verdict)
    }

    pub(super) fn supported_guest(active: &Active) -> bool {
        if active.execution_class == "descendant-contained" {
            return active.custody == Custody::NativeGuest && Self::supported_contained(active);
        }
        let checked = || -> io::Result<()> {
            let frozen = Frozen::read(active)?;
            let crate::native_guest::workload::Workload::QemuHvf(kind) = frozen.workload() else {
                return Err(invalid());
            };
            let selected = crate::native_guest::qemu_profile::Selection::new(kind);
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
            crate::native_guest::qemu_profile::validate_prejoin(
                selected,
                &value,
                &active.generation,
            )?;
            if !record.unchanged() || !frozen.unchanged() {
                return Err(invalid());
            }
            Ok(())
        };
        active.custody == Custody::NativeGuest && checked().is_ok()
    }

    /// A complete original guest outcome (success, failure or an earlier
    /// recovery) already proves its own cleanup: only the existing retirement
    /// protocol is resumed. A verified custody with its complete original
    /// result is forwarded. Otherwise a launched owner without a custody
    /// terminal, a custody whose result slot is empty, or a prelaunch owner
    /// is closed as a failure by the dedicated recovery (the bash custodian's
    /// frontiers); no child or result is recreated and no success is
    /// inferred. Any other partial guest outcome stays with its Active.
    pub(super) fn retire_stale_guest(
        &self,
        active: &Active,
    ) -> Result<(), (&'static str, io::Error)> {
        // Exactly one closing family per execution class: a native
        // Containerization owner closes only through its own owner_lost
        // closure; every other owner keeps lane Q's forward / recovery path.
        if stale_guest_route(&active.execution_class) == StaleGuestRoute::ContainerizationOwnerLost
        {
            if self.guest_validate_owner(active).is_err() {
                Self::contained_close_owner_lost(active)
                    .map_err(|e| ("stale_custody_failed", e))?;
                self.guest_validate_owner(active).map_err(|_| {
                    (
                        "stale_custody_failed",
                        data::invalid("native_containerization_owner_lost_unverified"),
                    )
                })?;
            }
            // #239 #257: owner records may lack their directory sync.
            fsio::fsync_dir(&active.owner_evidence_root)
                .map_err(|e| ("stale_retirement_failed", e))?;
            return scheduler::retire_active(self.roots(), active).map_err(|_| {
                (
                    "stale_retirement_failed",
                    data::invalid("native_guest_retirement_frontier_incomplete"),
                )
            });
        }
        if self.guest_validate_owner(active).is_err() && forward::eligible(active) {
            // bash `owner_pair_ready`: finish the complete original decision.
            forward::complete(&self.roots().active, active, self.req.interrupt)
                .map_err(|error| ("stale_owner_terminal_failed", error))?;
            self.guest_validate_owner(active).map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    data::invalid("native_guest_forward_chain_unreadable"),
                )
            })?;
        } else if self.guest_validate_owner(active).is_err() {
            let source =
                sourcegen::source_generation(&self.req.git, &self.req.repo_root).map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        data::invalid("native_guest_recovery_source_unavailable"),
                    )
                })?;
            recovery::recover(&self.roots().active, active, &source, self.req.interrupt)
                .map_err(|error| ("stale_custody_failed", error))?;
            self.guest_validate_owner(active).map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    data::invalid("native_guest_recovery_chain_unreadable"),
                )
            })?;
        }
        // #239 #257: owner records may lack their directory sync.
        fsio::fsync_dir(&active.owner_evidence_root).map_err(|e| ("stale_retirement_failed", e))?;
        scheduler::retire_active(self.roots(), active).map_err(|_| {
            (
                "stale_retirement_failed",
                data::invalid("native_guest_retirement_frontier_incomplete"),
            )
        })
    }
}

/// The only stale-owner closure a native guest Active may take. The class is
/// the original Active's; a closure never chooses the other family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StaleGuestRoute {
    /// `descendant-contained`: `native_guest::owner_lost` (lane C).
    ContainerizationOwnerLost,
    /// Every other native guest owner: `forward` / `recovery` (lane Q), which
    /// themselves accept only `qemu-guest-contained`.
    QemuForwardOrRecovery,
}
pub(super) fn stale_guest_route(execution_class: &str) -> StaleGuestRoute {
    if execution_class == "descendant-contained" {
        StaleGuestRoute::ContainerizationOwnerLost
    } else {
        StaleGuestRoute::QemuForwardOrRecovery
    }
}

#[derive(Clone, Copy)]
enum GuestFamily {
    Success,
    Failure,
    Recovered,
}

impl Guest {
    pub(super) fn new(projection: Projection) -> Self {
        Self {
            projection,
            adopted_runtime: None,
            prepared: None,
            active: None,
            frozen: None,
            launch: None,
            successful: None,
            failed: None,
            deadlines: Deadlines::new(hostproc::monotonic_ms()),
        }
    }
}

impl Flight<'_> {
    pub(super) fn guest_inputs_unchanged(&self) -> bool {
        self.guest.as_ref().is_none_or(|guest| {
            guest
                .projection
                .unchanged(&self.req.git, guest.deadlines.observation())
                .is_ok()
        })
    }
    pub(super) fn owner_publications(&self) -> io::Result<&crate::reserved_publication::Owner> {
        match &self.guest {
            Some(guest) => guest.publications(),
            None => self.publications.as_ref().ok_or_else(invalid),
        }
    }
    pub(super) fn guest_publication_fence(&self) -> io::Result<()> {
        if let Some(guest) = &self.guest {
            guest.active_fence()?;
            guest
                .projection
                .effect_fence(&self.req.git, guest.deadlines.publication()?)?;
        }
        Ok(())
    }
    pub(super) fn owner_supervision_paths(&self) -> scheduler::SupervisionPaths {
        if self.guest.is_some() {
            scheduler::SupervisionPaths {
                directory: prebound::directory(&self.owner_root),
                prebound: prebound::path(&self.owner_root),
                terminal: prebound::terminal_path(&self.owner_root),
            }
        } else {
            scheduler::supervision_paths(&self.owner_root)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_phase_deadlines_never_refresh_with_later_observations() {
        let mut deadlines = Deadlines::new(100);
        assert_eq!(deadlines.observation(), 300_100);
        assert!(deadlines.publication().is_err());
        assert!(deadlines.start_completion(500).is_err());
        // A queue wait precedes a new owner admission; it does not authorize
        // replaying that admission or refreshing its observations.
        assert_eq!(deadlines.start_admission(500_000).unwrap(), 800_000);
        assert!(deadlines.start_admission(900_000).is_err());
        assert_eq!(deadlines.observation(), 800_000);
        assert_eq!(deadlines.start_completion(1_000_000).unwrap(), 1_300_000);
        assert_eq!(deadlines.start_completion(1_299_999).unwrap(), 1_300_000);
        assert!(deadlines.start_completion(1_300_000).is_err());
        assert!(deadlines.start_completion(2_000_000).is_err());
        assert_eq!(deadlines.publication().unwrap(), 1_300_000);
        assert_eq!(deadlines.observation(), 1_300_000);
    }

    #[test]
    fn guest_child_env_discards_ambient_authority_and_rebuilds_exact_context() {
        let loaded = crate::policy::testing::checkout_policy();
        let interrupt = AtomicI32::new(0);
        let mut flight = Flight::new(Request {
            loaded: &loaded,
            git: Git::new(&loaded.policy, Path::new("/usr/bin/git")),
            python: "/usr/bin/python3".into(),
            repo_root: loaded.root.clone(),
            scope: vec![],
            class: "qemu-guest-contained".into(),
            command: vec![],
            passthrough: vec![],
            targets: Targets::default(),
            timeout_secs: Some(900),
            broker_wait_secs: 1,
            capture_stdout: false,
            env: vec![],
            native_platform: "macos".into(),
            source_before: "d".repeat(64),
            request_started_mono_ms: 123,
            interrupt: &interrupt,
        });
        let args = [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            "dawn-virgl-shared",
            "capture",
            "--workload-root",
            "/synthetic/out/review/workload",
            "--manifest-sha256",
            &"a".repeat(64),
            "--evidence-root",
            "/synthetic/out/review/output",
        ]
        .map(|s| s.as_bytes().to_vec())
        .to_vec();
        let command = qemu_projection::Command::parse(&args, "qemu-guest-contained", 900).unwrap();
        let mut guest = Guest::new(Projection::Qemu(Box::new(
            qemu_projection::Session::new(&loaded.root, &flight.req.source_before, command)
                .unwrap(),
        )));
        guest.deadlines = Deadlines::new(0);
        flight.guest = Some(guest);
        flight.identity = Some(FlightIdentity {
            action_id: "a".repeat(64),
            invocation_digest: "b".repeat(64),
            semantic_env_digest: format!("sha256:{}", "c".repeat(64)),
            execution_class: flight.req.class.clone(),
            worktree_identity: "e".repeat(64),
            scope_digest: "f".repeat(64),
            git_common_identity: "1".repeat(64),
            semantic_env_json: "{}".into(),
            source_before: flight.req.source_before.clone(),
            command: args,
        });
        flight.owner_nonce = "2".repeat(64);
        flight.lease_epoch = 3;
        flight.child_env = [
            "PATH",
            "HOME",
            "DYLD_INSERT_LIBRARIES",
            "SYNTHETIC_SECRET",
            "KAGIROI_BUILD_BROKER_ACTION_ID",
            "KAGIROI_BUILD_BROKER_UNEXPECTED",
        ]
        .map(|k| {
            (
                k.as_bytes().to_vec(),
                b"caller-value-must-not-survive".to_vec(),
            )
        })
        .to_vec();
        flight.guest_child_environment();
        assert_eq!(flight.child_env.len(), 13);
        assert!(
            !flight
                .child_env
                .iter()
                .any(|(_, v)| v == b"caller-value-must-not-survive")
        );
        assert_eq!(
            envscan::lookup(&flight.child_env, "PATH"),
            Some(b"/usr/bin:/bin".as_slice())
        );
        assert_eq!(
            envscan::lookup(&flight.child_env, "HOME"),
            Some(b"/var/empty".as_slice())
        );
        assert_eq!(
            envscan::lookup(&flight.child_env, "KAGIROI_BUILD_BROKER_ACTION_ID"),
            Some(format!("sha256:{}", "a".repeat(64)).as_bytes())
        );
        assert_eq!(
            envscan::lookup(
                &flight.child_env,
                "KAGIROI_BUILD_BROKER_GUEST_WORKLOAD_CONTRACT"
            ),
            Some(b"DawnVirglSharedPagesV1".as_slice())
        );
        for key in [
            "DYLD_INSERT_LIBRARIES",
            "SYNTHETIC_SECRET",
            "KAGIROI_BUILD_BROKER_UNEXPECTED",
        ] {
            assert!(envscan::lookup(&flight.child_env, key).is_none());
        }
    }

    #[test]
    fn guest_owner_dispatch_uses_guest_runtime_and_never_generic_supervision() {
        let loaded = crate::policy::testing::checkout_policy();
        let interrupt = AtomicI32::new(0);
        let flight = Flight::new(Request {
            loaded: &loaded,
            git: Git::new(&loaded.policy, Path::new("/usr/bin/git")),
            python: "/usr/bin/python3".into(),
            repo_root: loaded.root.clone(),
            scope: b"synthetic-guest-reader-dispatch".to_vec(),
            class: "qemu-guest-contained".into(),
            command: vec![],
            passthrough: vec![],
            targets: Targets::default(),
            timeout_secs: Some(900),
            broker_wait_secs: 1,
            capture_stdout: false,
            env: vec![],
            native_platform: "macos".into(),
            source_before: "d".repeat(64),
            request_started_mono_ms: hostproc::monotonic_ms(),
            interrupt: &interrupt,
        });
        prebound::writer::with_synthetic_closed_owner(|active| {
            // The fixture's envelope is synthetic, not a scheduler-accepted
            // production Active. Exercise the already-authenticated family
            // dispatch without acquiring or retiring any real lease.
            assert!(Flight::supported_guest(active));
            let one = flight
                .validate_owner_terminal(active, OwnerPolicy::Current)
                .unwrap_or_else(|_| panic!("guest chain rejected"));
            let two = flight
                .validate_owner_terminal(active, OwnerPolicy::Current)
                .unwrap_or_else(|_| panic!("guest reread rejected"));
            assert_eq!(one.snapshot_digest, two.snapshot_digest);
            assert_eq!(one.status, "done");
            assert_eq!(one.exit_code, 0);
            assert!(!one.blocked);
            let runtime = one.guest_runtime.unwrap();
            assert_eq!(runtime["runtime_receipt_joined"], true);
            assert_eq!(runtime["host_descendant_containment_claim"], false);
            assert_eq!(runtime["acceptance_eligible"], false);
            let mut generic = active.clone();
            generic.custody = Custody::Native;
            assert!(
                flight
                    .validate_owner_terminal(&generic, OwnerPolicy::Current)
                    .is_err()
            );
            let mut wrong_class = active.clone();
            wrong_class.execution_class = "authority-free-local-diagnostic".into();
            assert!(
                flight
                    .validate_owner_terminal(&wrong_class, OwnerPolicy::Current)
                    .is_err()
            );
            let original = active.owner_evidence_root.join("result.json");
            let bytes = fs::read(&original).unwrap();
            let old = original.with_file_name("retained-original-result.json");
            fs::rename(&original, &old).unwrap();
            fs::write(&original, bytes).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&original, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(
                flight
                    .validate_owner_terminal(active, OwnerPolicy::Current)
                    .is_err()
            );
        });
    }

    #[test]
    fn each_stale_guest_class_selects_exactly_one_closing_family() {
        assert_eq!(
            stale_guest_route("descendant-contained"),
            StaleGuestRoute::ContainerizationOwnerLost
        );
        for class in [
            "qemu-guest-contained",
            "authority-free-local-diagnostic",
            "containerization-guest-contained",
        ] {
            assert_eq!(
                stale_guest_route(class),
                StaleGuestRoute::QemuForwardOrRecovery
            );
        }
    }
}
