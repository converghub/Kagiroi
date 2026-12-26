//! Task custody for the fixed, disposable Kagiroi self-host build workload.
//! The boot owner admits the invocation and supplies its live receipt. This
//! module neither spawns a host command nor interprets a caller's argv.
use crate::{
    ArtifactRefV1, CreateTaskRequestV1, FileTaskStore, TaskError, TaskEventV1, TaskSnapshotV1,
    TaskState, TaskWorkV1, domain, reservation, storage::StorageBudget,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Outer wall-time allowance for a disposable cold full-image build.
pub const KERNEL_IMAGE_WALL_LIMIT_MS: u64 = 3 * 60 * 60 * 1000;
/// The Task finishes before the outer owner collects its final receipts.
pub const COLD_KERNEL_IMAGE_TASK_MS: u64 = KERNEL_IMAGE_WALL_LIMIT_MS - 90_000;

/// Publish the verified files of a guest build as one durable, non-replacing directory.
pub fn publish_boot_artifacts(staging: &Path, destination: &Path) -> Result<(), TaskError> {
    crate::durable_fs::publish_rename(staging, destination)
}

/// A previous export can save writes, never supply evidence. Compare against
/// this Task's already verified bytes both before and after the clone. A miss
/// permits an ordinary write only before creating anything in staging.
#[cfg(target_os = "macos")]
pub fn clone_service_product(
    source: &std::fs::File,
    staging: &Path,
    name: &str,
    expected: &[u8],
) -> Result<bool, TaskError> {
    use std::os::unix::fs::{FileExt, MetadataExt};
    if !matches!(name, "diagnosticsos.elf" | "diagnosticsos.kex")
        || !(64..=2 << 20).contains(&expected.len())
    {
        return Err(domain::rejected("guest_service_clone_scope"));
    }
    let Ok(input) = crate::store::open_private_input(source, name) else {
        return Ok(false);
    };
    let size = expected.len() as u64;
    let original = input.metadata()?;
    if original.len() != size || original.mode() & 0o7777 != 0o400 {
        return Ok(false);
    }
    let mut bytes = vec![0; expected.len()];
    if input.read_exact_at(&mut bytes, 0).is_err() || bytes != expected {
        return Ok(false);
    }
    let target = staging.join(name);
    let copy = match crate::tree_clone::clone_readonly(&input, &target, size) {
        Ok(copy) => copy,
        Err(reason) => match target.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            _ => return Err(domain::rejected(format!("guest_service_clone:{reason}"))),
        },
    };
    crate::durable::sync(&copy)?;
    copy.read_exact_at(&mut bytes, 0)?;
    let held = copy.metadata()?;
    let named = target.symlink_metadata()?;
    if held.len() != size
        || held.mode() & 0o7777 != 0o400
        || held.nlink() != 1
        || (held.dev(), held.ino()) != (named.dev(), named.ino())
        || bytes != expected
    {
        return Err(domain::rejected("guest_service_clone_changed"));
    }
    Ok(true)
}

pub const CREATE_SCHEMA: &str = "kagiroi.task.create.v3";
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GuestBuildWorkload {
    #[default]
    BuildHelpers,
    HelloApplication,
    DiagnosticsServiceBuild,
    KernelImage,
    GenerationProbe,
}

impl GuestBuildWorkload {
    fn is_default(&self) -> bool {
        *self == Self::BuildHelpers
    }
    pub fn service(self) -> &'static str {
        match self {
            Self::BuildHelpers => "self-host-s1b",
            Self::HelloApplication => "self-host-s2a",
            Self::DiagnosticsServiceBuild => "self-host-s2b-build",
            Self::KernelImage => "self-host-s3-image",
            Self::GenerationProbe => "self-host-s5-probe",
        }
    }
    pub(crate) fn step(self) -> &'static str {
        match self {
            Self::BuildHelpers => "fixed-self-host-s1b",
            Self::HelloApplication => "fixed-self-host-s2a",
            Self::DiagnosticsServiceBuild => "fixed-self-host-s2b-build",
            Self::KernelImage => "fixed-self-host-s3-image",
            Self::GenerationProbe => "fixed-self-host-s5-probe",
        }
    }
}
pub(crate) const CAPTURE: &str = "guest-build-capture.json";
const SERVICE_BUNDLE: &str = "diagnosticsos.bundle";

#[cfg(target_os = "macos")]
mod retained;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GuestBuildInputV1 {
    #[serde(default, skip_serializing_if = "GuestBuildWorkload::is_default")]
    pub workload: GuestBuildWorkload,
    pub owner_episode_digest: String,
    pub source_generation: String,
    pub boot_artifacts_digest: String,
    pub kernel_sha256: String,
    pub qemu_sha256: String,
    pub workload_image_digest: String,
}

fn sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl GuestBuildInputV1 {
    pub(crate) fn valid(&self) -> bool {
        sha256_hex(&self.kernel_sha256)
            && [
                &self.owner_episode_digest,
                &self.source_generation,
                &self.boot_artifacts_digest,
                &self.qemu_sha256,
                &self.workload_image_digest,
            ]
            .into_iter()
            .all(|text| text.strip_prefix("sha256:").is_some_and(sha256_hex))
    }

    pub fn request_id(&self) -> String {
        format!("{}-{}", self.workload.service(), self.owner_episode_digest)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum GuestBuildOutcomeV1 {
    Verified {
        elf_sha256: String,
    },
    VerifiedImage {
        image_sha256: String,
    },
    /// A bounded S3 edit returned before building a boot image.
    VerifiedServiceEdit {
        elf_sha256: String,
        kex_sha256: String,
    },
    NeedsReadOnlySerdeDerive {
        sha256: String,
    },
    Rejected,
    StorageUnverified,
    SourceDrift,
    DeadlineExceeded,
    TerminationUnknown,
}

impl GuestBuildOutcomeV1 {
    pub(crate) fn succeeded(&self) -> bool {
        matches!(
            self,
            Self::Verified { .. } | Self::VerifiedImage { .. } | Self::VerifiedServiceEdit { .. }
        )
    }

    fn requires_artifact(&self) -> bool {
        self.succeeded() || matches!(self, Self::NeedsReadOnlySerdeDerive { .. })
    }

    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Verified { .. } => "guest_build_verified",
            Self::VerifiedImage { .. } => "guest_image_built",
            Self::VerifiedServiceEdit { .. } => "guest_service_edit_verified",
            Self::NeedsReadOnlySerdeDerive { .. } => "guest_build_needs_read_only_serde_derive",
            Self::Rejected => "guest_build_rejected",
            Self::StorageUnverified => "guest_build_storage_unverified",
            Self::SourceDrift => "guest_build_source_drift",
            Self::DeadlineExceeded => "guest_build_deadline_exceeded",
            Self::TerminationUnknown => "guest_build_termination_unknown",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GuestBuildReceiptV1 {
    pub input: GuestBuildInputV1,
    pub outcome: GuestBuildOutcomeV1,
    pub capture: ArtifactRefV1,
    /// Absent on historical receipts. Never synthesize a reference on replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_bundle: Option<ArtifactRefV1>,
}

impl GuestBuildReceiptV1 {
    pub(crate) fn valid_for(&self, input: &GuestBuildInputV1, max_output_bytes: u64) -> bool {
        &self.input == input
            && self.capture.name == CAPTURE
            && sha256_hex(&self.capture.sha256)
            && (1..=max_output_bytes).contains(&self.capture.bytes)
            && self.service_bundle.as_ref().is_none_or(|bundle| {
                input.workload == GuestBuildWorkload::KernelImage
                    && matches!(
                        self.outcome,
                        GuestBuildOutcomeV1::VerifiedServiceEdit { .. }
                            | GuestBuildOutcomeV1::DeadlineExceeded
                            | GuestBuildOutcomeV1::StorageUnverified
                    )
                    && bundle.name == SERVICE_BUNDLE
                    && sha256_hex(&bundle.sha256)
                    && (1..=max_output_bytes - self.capture.bytes).contains(&bundle.bytes)
            })
            && match &self.outcome {
                GuestBuildOutcomeV1::Verified { elf_sha256 } => {
                    input.workload != GuestBuildWorkload::KernelImage && sha256_hex(elf_sha256)
                }
                GuestBuildOutcomeV1::VerifiedImage { image_sha256 } => {
                    input.workload == GuestBuildWorkload::KernelImage && sha256_hex(image_sha256)
                }
                GuestBuildOutcomeV1::VerifiedServiceEdit {
                    elf_sha256,
                    kex_sha256,
                } => {
                    input.workload == GuestBuildWorkload::KernelImage
                        && sha256_hex(elf_sha256)
                        && sha256_hex(kex_sha256)
                        && elf_sha256 != kex_sha256
                }
                GuestBuildOutcomeV1::NeedsReadOnlySerdeDerive { sha256 } => {
                    input.workload == GuestBuildWorkload::KernelImage && sha256_hex(sha256)
                }
                _ => true,
            }
    }
}

/// The exclusive owner persists step intent before boot. Losing this guard
/// without a terminal receipt leaves the intent and reservation recoverable
/// by the ordinary Task restart path. It never synthesizes a release.
pub struct GuestBuildAttempt {
    store: FileTaskStore,
    id: String,
    dir: PathBuf,
    evidence_root: PathBuf,
    input: GuestBuildInputV1,
    lease: reservation::Lease,
    _lock: domain::RunLease,
    deadline: Instant,
    max_output_bytes: u64,
}

impl GuestBuildAttempt {
    pub fn start(
        store: FileTaskStore,
        request: CreateTaskRequestV1,
        evidence_root: &Path,
    ) -> Result<Self, TaskError> {
        let TaskWorkV1::GuestBuild { input } = &request.work else {
            return Err(domain::rejected("guest_build_request_required"));
        };
        let input = input.clone();
        let budget = request.budget.clone();
        let submitted = store.submit(request)?;
        let id = submitted.task_id;
        let dir = store.task_dir(&id)?;
        let lock = domain::run_lock(&dir)?;
        let current = store.load(&id)?;
        if current.state != TaskState::Submitted || current.cancel_requested {
            return Err(domain::rejected(
                "guest_build_attempt_already_owned_or_terminal",
            ));
        }
        let parent = evidence_root
            .parent()
            .ok_or_else(|| domain::rejected("guest_build_evidence_root_invalid"))?;
        let (admission, lease) = reservation::reserve(
            &store,
            &reservation::Request {
                task_id: &id,
                roots: &[("task_state", store.root()), ("guest_capture", parent)],
                resources: &[("task_state", &dir), ("guest_capture", evidence_root)],
                budget: &StorageBudget::default(),
                lifetime_ms: budget.max_wall_time_ms,
            },
        )?;
        let Some(lease) = lease else {
            let reason = admission["reason"]
                .as_str()
                .unwrap_or("storage_not_admitted");
            return Err(domain::rejected(format!("guest_build_admission:{reason}")));
        };
        store.append(&id, current.sequence, TaskEventV1::TaskAdmitted)?;
        store.append_current(
            &id,
            TaskEventV1::StepStarted {
                step: input.workload.step().into(),
            },
        )?;
        Ok(Self {
            store,
            id,
            dir,
            evidence_root: evidence_root.to_owned(),
            input,
            lease,
            _lock: lock,
            deadline: Instant::now() + Duration::from_millis(budget.max_wall_time_ms),
            max_output_bytes: budget.max_output_bytes,
        })
    }

    pub fn stop_check(&self) -> impl FnMut() -> bool + Send + 'static {
        let store = self.store.clone();
        let id = self.id.clone();
        let deadline = self.deadline;
        let mut next_check = Instant::now();
        move || {
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            if now < next_check {
                return false;
            }
            next_check = now + Duration::from_secs(1);
            match store.load(&id) {
                Ok(task) => task.cancel_requested,
                Err(TaskError::Busy) => false,
                Err(_) => true,
            }
        }
    }

    /// Measure the same two areas as admission, while the owner still holds
    /// the run lock. The ledger combines their usage on each filesystem and
    /// decides whether any extra space can be reserved. A partial walk never
    /// proves a verified result fits, but is still recorded as a lower bound.
    fn record_closing_usage(&self) -> bool {
        use crate::storage::{MAX_WALK_ENTRIES, usage};
        use reservation::{Growth, Phase};
        let areas = [
            ("task_state", self.dir.as_path()),
            ("guest_capture", self.evidence_root.as_path()),
        ]
        .map(|(kind, path)| {
            let mut measured = usage(path, MAX_WALK_ENTRIES);
            measured.complete &= path.symlink_metadata().is_ok_and(|m| m.is_dir());
            (kind, path, measured)
        });
        let result = reservation::record_growth(
            &self.store,
            &self.lease,
            Phase::Closing,
            &areas,
            &StorageBudget::default(),
        );
        matches!(result, Ok(Growth::Within(_) | Growth::Extended(_)))
            && areas.iter().all(|(_, _, usage)| usage.complete)
    }

    pub fn evidence_root(&self) -> &Path {
        &self.evidence_root
    }

    pub fn finish(
        self,
        outcome: GuestBuildOutcomeV1,
        capture: &[u8],
    ) -> Result<TaskSnapshotV1, TaskError> {
        self.finish_with_bundle(outcome, capture, None)
    }

    fn save_service_bundle(
        &self,
        outcome: &GuestBuildOutcomeV1,
        capture: &[u8],
        bundle: Option<&[u8]>,
        limit: u64,
    ) -> Result<Option<ArtifactRefV1>, TaskError> {
        let GuestBuildOutcomeV1::VerifiedServiceEdit {
            elf_sha256,
            kex_sha256,
        } = outcome
        else {
            return Ok(None);
        };
        let Some(bytes) = bundle.filter(|b| !b.is_empty() && b.len() as u64 <= limit) else {
            return Ok(None);
        };
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(capture) else {
            return Ok(None);
        };
        let disk = &record["workspace_disk_readback"];
        let digest = crate::sha256(bytes);
        if self.input.workload != GuestBuildWorkload::KernelImage
            || disk["bytes"] != bytes.len()
            || disk["sha256"] != digest
            || disk["service"]["elf_sha256"].as_str() != Some(elf_sha256)
            || disk["service"]["kex_sha256"].as_str() != Some(kex_sha256)
        {
            return Ok(None);
        }
        #[cfg(target_os = "macos")]
        if retained::publish_clone(self, outcome, bytes, limit)? {
            return Ok(Some(ArtifactRefV1 {
                name: SERVICE_BUNDLE.into(),
                bytes: bytes.len() as u64,
                sha256: digest,
            }));
        }
        crate::runner::save(&self.dir, SERVICE_BUNDLE, bytes).map(Some)
    }

    /// A new successful service edit must be recoverable from the Task.
    /// The guest verifier supplies the exact original wire bytes. Never
    /// charge capacity or publish a reference for a different workload.
    pub fn finish_with_bundle(
        self,
        mut outcome: GuestBuildOutcomeV1,
        capture: &[u8],
        bundle: Option<&[u8]>,
    ) -> Result<TaskSnapshotV1, TaskError> {
        if capture.is_empty() || capture.len() as u64 > self.max_output_bytes {
            return Err(TaskError::BudgetExceeded("guest build capture".into()));
        }
        let saved_capture = crate::runner::save(&self.dir, CAPTURE, capture)?;
        // Count the full logical size even when the new inode shares extents.
        let service_bundle = self.save_service_bundle(
            &outcome,
            capture,
            bundle,
            self.max_output_bytes - saved_capture.bytes,
        )?;
        if matches!(outcome, GuestBuildOutcomeV1::VerifiedServiceEdit { .. })
            && service_bundle.is_none()
        {
            outcome = GuestBuildOutcomeV1::StorageUnverified;
        }
        // Never scan a possibly live guest's directory or mask the hold
        // with an accounting error. A confirmed failure keeps its cause.
        if outcome != GuestBuildOutcomeV1::TerminationUnknown {
            let accounted = self.record_closing_usage();
            if outcome.requires_artifact() {
                if Instant::now() >= self.deadline {
                    outcome = GuestBuildOutcomeV1::DeadlineExceeded;
                } else if !accounted {
                    outcome = GuestBuildOutcomeV1::StorageUnverified;
                }
            }
        }
        let snapshot = self.store.append_current(
            &self.id,
            TaskEventV1::GuestBuildFinished {
                receipt: GuestBuildReceiptV1 {
                    input: self.input,
                    outcome,
                    capture: saved_capture,
                    service_bundle,
                },
            },
        )?;
        reservation::finish(&self.store, &self.lease, &snapshot)?;
        Ok(snapshot)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{SourceIdentityV1, TaskBudgetV1, apply_event, runner, sha256, task_id_for_request};

    fn input() -> GuestBuildInputV1 {
        GuestBuildInputV1 {
            workload: GuestBuildWorkload::BuildHelpers,
            owner_episode_digest: format!("sha256:{}", "1".repeat(64)),
            source_generation: format!("sha256:{}", "2".repeat(64)),
            boot_artifacts_digest: format!("sha256:{}", "3".repeat(64)),
            kernel_sha256: "4".repeat(64),
            qemu_sha256: format!("sha256:{}", "5".repeat(64)),
            workload_image_digest: format!("sha256:{}", "6".repeat(64)),
        }
    }

    fn request() -> CreateTaskRequestV1 {
        let input = input();
        CreateTaskRequestV1 {
            schema: CREATE_SCHEMA.into(),
            request_id: input.request_id(),
            intent: "verify fixed build".into(),
            service: "self-host-s1b".into(),
            source: SourceIdentityV1 {
                repository: "/source".into(),
                commit: "a".repeat(40),
            },
            work: TaskWorkV1::GuestBuild { input },
            budget: TaskBudgetV1 {
                max_wall_time_ms: 30_000,
                max_output_bytes: 1024,
                max_steps: 1,
                max_attempts: 1,
            },
        }
    }

    pub(crate) fn receipt(outcome: GuestBuildOutcomeV1) -> GuestBuildReceiptV1 {
        GuestBuildReceiptV1 {
            input: input(),
            outcome,
            service_bundle: None,
            capture: ArtifactRefV1 {
                name: CAPTURE.into(),
                sha256: sha256(b"receipt"),
                bytes: 7,
            },
        }
    }

    fn executing() -> TaskSnapshotV1 {
        let request = request();
        let id = task_id_for_request(&request.request_id);
        let submitted = apply_event(None, &id, &TaskEventV1::TaskSubmitted { request }).unwrap();
        let admitted = apply_event(Some(&submitted), &id, &TaskEventV1::TaskAdmitted).unwrap();
        apply_event(
            Some(&admitted),
            &id,
            &TaskEventV1::StepStarted {
                step: GuestBuildWorkload::BuildHelpers.step().into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn typed_finish_rejects_replay_and_holds_unknown_termination() {
        let active = executing();
        let id = &active.task_id;
        let verified = || GuestBuildOutcomeV1::Verified {
            elf_sha256: "e".repeat(64),
        };
        let mut wrong = receipt(verified());
        wrong.input.owner_episode_digest = format!("sha256:{}", "f".repeat(64));
        assert!(
            apply_event(
                Some(&active),
                id,
                &TaskEventV1::GuestBuildFinished { receipt: wrong }
            )
            .is_err()
        );
        let ended = apply_event(
            Some(&active),
            id,
            &TaskEventV1::GuestBuildFinished {
                receipt: receipt(verified()),
            },
        )
        .unwrap();
        assert_eq!(ended.state, TaskState::Completed);
        assert!(ended.guest_actual && ended.verification_passed);
        assert!(!ended.acceptance_eligible && !ended.release_proof);
        assert!(crate::closeout::retirement_hold(&ended).is_none());
        let unknown = apply_event(
            Some(&active),
            id,
            &TaskEventV1::GuestBuildFinished {
                receipt: receipt(GuestBuildOutcomeV1::TerminationUnknown),
            },
        )
        .unwrap();
        assert_eq!(unknown.state, TaskState::Quarantined);
        assert_eq!(
            crate::closeout::retirement_hold(&unknown).as_deref(),
            Some("effect_outcome_unknown")
        );

        let cancelled =
            apply_event(Some(&active), id, &TaskEventV1::CancellationRequested).unwrap();
        let ended = apply_event(
            Some(&cancelled),
            id,
            &TaskEventV1::GuestBuildFinished {
                receipt: receipt(verified()),
            },
        )
        .unwrap();
        assert_eq!(ended.state, TaskState::Cancelled);
        assert!(!ended.verification_passed);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn service_export_clone_needs_the_exact_private_product() {
        use std::fs::{self, File, Permissions};
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let directory = File::open(old.path()).unwrap();
        let name = "diagnosticsos.elf";
        let input = old.path().join(name);
        let output = new.path().join(name);
        let data = vec![23; 128 * 1024];
        let attempt = |wanted: &[u8]| clone_service_product(&directory, new.path(), name, wanted);
        assert!(!attempt(&data).unwrap());
        let other = old.path().join("other");
        fs::write(&other, &data).unwrap();
        fs::set_permissions(&other, Permissions::from_mode(0o400)).unwrap();
        symlink(&other, &input).unwrap();
        assert!(!attempt(&data).unwrap());
        fs::remove_file(&input).unwrap();
        fs::hard_link(&other, &input).unwrap();
        assert!(!attempt(&data).unwrap());
        fs::remove_file(other).unwrap();
        fs::set_permissions(&input, Permissions::from_mode(0o600)).unwrap();
        assert!(!attempt(&data).unwrap());
        fs::set_permissions(&input, Permissions::from_mode(0o400)).unwrap();
        let mut wrong = data.clone();
        wrong[0] ^= 1;
        assert!(!attempt(&wrong).unwrap());
        assert!(!output.exists());
        let supported = crate::tree_clone::clone_file(&input, &new.path().join("probe"), false);
        let cloned = attempt(&data).unwrap();
        assert!(cloned || supported.is_err());
        if cloned {
            let meta = output.symlink_metadata().unwrap();
            assert_ne!(meta.ino(), input.metadata().unwrap().ino());
            assert_eq!(meta.mode() & 0o7777, 0o400);
            assert_eq!(meta.nlink(), 1);
            assert!(attempt(&data).is_err());
            fs::remove_file(input).unwrap();
            assert_eq!(fs::read(output).unwrap(), data);
        }
    }

    #[test]
    fn service_retention_uses_one_budget_and_blocks_reclamation_on_damage() {
        use std::fs;
        let bundle = vec![71; 4096];
        let outcome = GuestBuildOutcomeV1::VerifiedServiceEdit {
            elf_sha256: "1".repeat(64),
            kex_sha256: "2".repeat(64),
        };
        let capture = serde_json::to_vec(&serde_json::json!({"workspace_disk_readback":{
            "bytes":bundle.len(), "sha256":sha256(&bundle),
            "service":{"elf_sha256":"1".repeat(64),"kex_sha256":"2".repeat(64)}
        }}))
        .unwrap();
        let total = (capture.len() + bundle.len()) as u64;
        for case in ["missing", "changed", "limit", "exact"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let evidence = root.join("capture");
            fs::create_dir(&evidence).unwrap();
            let store = FileTaskStore::open(root.join("tasks")).unwrap();
            let mut request = request();
            let TaskWorkV1::GuestBuild { input } = &mut request.work else {
                unreachable!()
            };
            input.workload = GuestBuildWorkload::KernelImage;
            request.request_id = input.request_id();
            request.service = input.workload.service().into();
            request.budget.max_output_bytes = total - u64::from(case == "limit");
            let attempt = GuestBuildAttempt::start(store.clone(), request, &evidence).unwrap();
            let mut data = bundle.clone();
            if case == "changed" {
                data[0] ^= 1;
            }
            let task = attempt
                .finish_with_bundle(
                    outcome.clone(),
                    &capture,
                    (case != "missing").then_some(data.as_slice()),
                )
                .unwrap();
            let dir = store.task_dir(&task.task_id).unwrap();
            let reservation = reservation::entry(&store, &task.task_id);
            assert_eq!(reservation["state"], "released");
            let refs = runner::artifacts_for_snapshot(&store, &task).unwrap();
            if case != "exact" {
                assert_eq!(task.state, TaskState::Failed, "{case}");
                assert_eq!(
                    task.terminal_reason.as_deref(),
                    Some("guest_build_storage_unverified")
                );
                assert_eq!(refs.len(), 1);
                assert!(!dir.join(SERVICE_BUNDLE).exists());
                continue;
            }
            assert_eq!(task.state, TaskState::Completed);
            assert_eq!(refs.len(), 2);
            assert_eq!(refs.iter().map(|a| a.bytes).sum::<u64>(), total);
            assert!(reservation["last_owned_bytes"].as_u64().unwrap() >= total);
            let _lock = domain::run_lock(&dir).unwrap();
            let scratch = dir.join("workspace");
            fs::create_dir(&scratch).unwrap();
            fs::write(scratch.join("generated"), b"disposable").unwrap();
            let kept = dir.join(SERVICE_BUNDLE);
            let mut corrupt = bundle.clone();
            corrupt[1] ^= 1;
            fs::write(&kept, corrupt).unwrap();
            let held = crate::closeout::reclaim_task(&dir, &task, &refs);
            assert_eq!(held["status"], "held");
            assert_eq!(
                held["reason"],
                "artifact_digest_mismatch:diagnosticsos.bundle"
            );
            assert!(scratch.is_dir());
            fs::write(&kept, &bundle).unwrap();
            let record = crate::closeout::reclaim_task(&dir, &task, &refs);
            assert_eq!(record["status"], "reclaimed", "{record}");
            assert_eq!(record["artifacts_checked"], 2);
            assert!(!scratch.exists());
            drop(_lock);
            let reopened = FileTaskStore::open(root.join("tasks")).unwrap();
            assert_eq!(
                runner::read_artifact(&reopened, &task.task_id, SERVICE_BUNDLE).unwrap(),
                bundle
            );
            assert_eq!(
                runner::read_artifact(&reopened, &task.task_id, CAPTURE).unwrap(),
                capture
            );
        }
    }

    #[test]
    fn guest_closeout_measures_both_roots_and_keeps_unknown_runs_reserved() {
        for (outcome, expected) in [
            (
                GuestBuildOutcomeV1::Verified {
                    elf_sha256: "e".repeat(64),
                },
                TaskState::Completed,
            ),
            (
                GuestBuildOutcomeV1::TerminationUnknown,
                TaskState::Quarantined,
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let store = FileTaskStore::open(root.join("tasks")).unwrap();
            let evidence = root.join("capture");
            std::fs::create_dir(&evidence).unwrap();
            let attempt = GuestBuildAttempt::start(store.clone(), request(), &evidence).unwrap();
            let before = reservation::entry(&store, &attempt.id);
            assert_eq!(before["state"], "reserved");
            let artifact = evidence.join("guest-built.bin");
            std::fs::write(&artifact, vec![7; 65536]).unwrap();
            let task = attempt.finish(outcome, b"receipt").unwrap();
            assert_eq!(task.state, expected);
            let after = reservation::entry(&store, &task.task_id);
            assert_eq!(after["generation"], before["generation"]);
            if expected == TaskState::Quarantined {
                assert_eq!(after["state"], "held");
                assert_eq!(after["observed_measure"], "not_measured");
                assert_eq!(after["hold"], "effect_outcome_unknown");
            } else {
                assert_eq!(after["state"], "released");
                assert_eq!(after["last_measure"], "complete");
                let bytes = crate::storage::usage(&evidence, 16).owned_bytes;
                assert!(after["last_owned_bytes"].as_u64().unwrap() >= bytes);
            }
            assert_eq!(std::fs::read(&artifact).unwrap(), vec![7; 65536]);
        }
    }

    #[test]
    fn fixed_guest_task_has_no_ambient_dispatch_or_patch_route() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let store = FileTaskStore::open(root.join("tasks")).unwrap();
        let submitted = store.submit(request()).unwrap();
        let id = &submitted.task_id;
        assert!(
            matches!(runner::run_task(&store, id), Err(TaskError::Rejected(reason))
            if reason == "guest_build_local_adapter_required")
        );
        assert_eq!(store.load(id).unwrap().state, TaskState::Submitted);
        let active = executing();
        assert!(
            apply_event(
                Some(&active),
                &active.task_id,
                &TaskEventV1::ToolCompleted {
                    step: GuestBuildWorkload::BuildHelpers.step().into(),
                    receipt: serde_json::json!({"child_reaped": true}),
                }
            )
            .is_err()
        );
    }

    #[test]
    fn service_edit_receipt_binds_both_products_to_s3() {
        let mut r = receipt(GuestBuildOutcomeV1::VerifiedServiceEdit {
            elf_sha256: "1".repeat(64),
            kex_sha256: "2".repeat(64),
        });
        assert!(!r.valid_for(&r.input, 1024));
        r.input.workload = GuestBuildWorkload::KernelImage;
        assert!(r.outcome.succeeded() && r.outcome.requires_artifact());
        assert!(r.valid_for(&r.input, 1024));
        for hash in ["1".repeat(64), "2".repeat(63)] {
            r.outcome = GuestBuildOutcomeV1::VerifiedServiceEdit {
                elf_sha256: "1".repeat(64),
                kex_sha256: hash,
            };
            assert!(!r.valid_for(&r.input, 1024));
        }
    }
}
