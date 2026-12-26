//! The authenticated preflight of the VM command.
//!
//! `ObservedInputs` holds the launcher, the unsigned runner and the two input
//! records. The session also authenticates the producers of the runner and of
//! the workload with `containerization_producer::verify_completed`: a finished
//! terminal or a matching JSON schema alone is not a producer. It grants no
//! execution by itself. The caller binds its digest into the action identity
//! and rechecks it before every effect.
use super::{Command, ObservedInputs, command::*};
use crate::{
    containerization_producer as producer, gitio::Git, hostproc,
    native_guest::workload::Containerization, protected_data as data, scheduler::ActiveContext,
    sourcegen,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
};

const RECEIPT_MAX: usize = 64 << 10;
const SCHEMA: &str = "kagiroi.build_broker.native_containerization_projection.v1";
pub const CONTRACT: &str = "NativeContainerizationProjectionV1";

/// Preflight failures, in the order they are checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    InputIdentity,
    ProducerReceipt,
    WorkloadRoot,
    WorkloadProducer,
}
impl Rejection {
    pub fn reason(self) -> &'static str {
        match self {
            Self::InputIdentity => "containerization_lifecycle_input_identity_invalid",
            Self::ProducerReceipt => "containerization_lifecycle_producer_receipt_invalid",
            Self::WorkloadRoot => "vm_capture_workload_root_invalid",
            Self::WorkloadProducer => "vm_capture_workload_producer_invalid",
        }
    }
}

fn invalid() -> io::Error {
    data::invalid("native_containerization_projection_changed_or_invalid")
}

/// The workloads whose identity binds a projection digest. Only
/// `identity.rs` asks; see `Containerization` for why it still names five.
pub fn native_mode(mode: Containerization) -> bool {
    matches!(
        mode,
        Containerization::OuterKvmKernelBuild
            | Containerization::InputVmCapture
            | Containerization::SurfaceCapture
            | Containerization::HelloHotloadCapture
            | Containerization::BoundaryPolicyCapture
    )
}

/// What a fresh closed-reader verification is compared against. The C1
/// reader's held parent versions include directory timestamps, and the
/// launcher creates the evidence root beside the workload root, so a check
/// that spans the run re-runs `verify_completed` from the original selection
/// and requires the identical signed plan and receipt (no refreshed baseline).
struct Context {
    roots: crate::scheduler::StateRoots,
    platform: String,
    replacement: String,
    ids: Vec<String>,
}
impl Context {
    fn of(context: &ActiveContext<'_>) -> Self {
        Self {
            roots: context.roots.clone(),
            platform: context.native_platform.into(),
            replacement: context.replacement_contract.into(),
            ids: context.class_ids.to_vec(),
        }
    }
    fn with<T>(&self, body: impl FnOnce(&ActiveContext<'_>) -> T) -> T {
        body(&ActiveContext {
            roots: &self.roots,
            native_platform: &self.platform,
            replacement_contract: &self.replacement,
            class_ids: &self.ids,
        })
    }
}

pub(super) struct Producer {
    receipt: data::HeldBlob,
    kind: producer::Kind,
    source: String,
    terminal: PathBuf,
    plan: Value,
    value: Value,
    context: Context,
}
impl Producer {
    fn verify(
        context: &ActiveContext<'_>,
        kind: producer::Kind,
        source: &str,
        terminal: PathBuf,
        receipt: data::Blob,
        value: Value,
    ) -> io::Result<Self> {
        let verified = producer::verify_completed(context, kind, source, &terminal)?;
        if *verified.receipt() != value {
            return Err(invalid());
        }
        verified.require_current()?;
        let producer = Self {
            receipt: receipt.hold()?,
            kind,
            source: source.into(),
            plan: verified.plan_reference(),
            terminal,
            value,
            context: Context::of(context),
        };
        if !producer.receipt.unchanged() {
            return Err(invalid());
        }
        Ok(producer)
    }
    fn check(&self) -> io::Result<()> {
        if !self.receipt.unchanged() {
            return Err(invalid());
        }
        let verified = self.context.with(|context| {
            producer::verify_completed(context, self.kind, &self.source, &self.terminal)
        })?;
        if *verified.receipt() != self.value || verified.plan_reference() != self.plan {
            return Err(invalid());
        }
        verified.require_current()?;
        if !self.receipt.metadata_unchanged() {
            return Err(invalid());
        }
        Ok(())
    }
    fn metadata(&self) -> io::Result<()> {
        if !self.receipt.metadata_unchanged() {
            return Err(invalid());
        }
        Ok(())
    }
    fn reference(&self) -> Value {
        json!({"path":self.receipt.blob.path,"digest":self.receipt.blob.digest,
            "plan":self.plan})
    }
}

struct Workload {
    root: data::Directory,
    manifest: data::HeldBlob,
    producer: Producer,
}

pub struct Session {
    repo: PathBuf,
    source: String,
    command: Command,
    inputs: ObservedInputs,
    runner: Producer,
    workload: Workload,
    value: Value,
    invalidated: Cell<bool>,
}

fn owner_terminal(repo: &Path, relative: &Value, action: Option<&str>) -> io::Result<PathBuf> {
    let text = relative.as_str().ok_or_else(invalid)?;
    let parts: Vec<&str> = text.split('/').collect();
    if text.starts_with('/')
        || parts.len() != 7
        || parts[..4] != ["out", "run", "build-broker", "owner-artifacts-v2"]
        || parts.iter().any(|p| matches!(*p, "" | "." | ".."))
        || !data::hex64(parts[4])
        || action.is_some_and(|a| a != parts[4])
        || parts[6] != "terminal.json"
        || !parts[5]
            .split_once('.')
            .is_some_and(|(e, n)| e.parse::<u64>().is_ok_and(|e| e > 0) && data::hex64(n))
    {
        return Err(invalid());
    }
    let path = repo.join(text);
    if data::normalized(&path)?.as_os_str() != path.as_os_str() {
        return Err(invalid());
    }
    Ok(path)
}

fn false_flags(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|k| value[*k] == false)
}

/// The fixed boot materialization record, checked before any owner exists.
fn boot_semantics(value: &Value) -> bool {
    data::keys(
        value,
        &[
            "schema_version",
            "role",
            "kernel_relative_name",
            "kernel_digest",
            "kernel_size_bytes",
            "kernel_allocated_bytes",
            "initfs_relative_name",
            "initfs_digest",
            "initfs_size_bytes",
            "initfs_allocated_bytes",
            "image_store_relative_name",
            "image_store_digest",
            "image_store_size_bytes",
            "image_store_allocated_bytes",
            "upstream_kernel_url",
            "upstream_archive_sha256",
            "upstream_archive_member",
            "upstream_vminit_index_digest",
            "upstream_vminit_arm64_v8_manifest_digest",
            "runtime",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) && value["schema_version"] == "kagiroi.containerization.boot_input_materialization.v1"
        && value["role"] == "diagnostic_input_materialization"
        && value["kernel_relative_name"] == "kernel"
        && value["initfs_relative_name"] == "initfs.ext4"
        && value["image_store_relative_name"] == "image-store"
        && value["initfs_size_bytes"] == 512u64 * 1024 * 1024
        && value["image_store_digest"]
            == "sha256:cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf"
        && value["upstream_vminit_arm64_v8_manifest_digest"]
            == "sha256:71f6c228becbb32398ee44b8569249524722c2e11030f61cc7a5673695e5a422"
        && ["kernel_digest", "initfs_digest", "image_store_digest"]
            .iter()
            .all(|k| data::digest(&value[*k]))
        && [
            "kernel_size_bytes",
            "initfs_size_bytes",
            "image_store_size_bytes",
        ]
        .iter()
        .all(|k| value[*k].as_u64().is_some_and(|v| v > 0))
        && false_flags(
            value,
            &[
                "runtime",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        )
}

/// The record of the materialized builder root. Only the closed role, schema
/// and false flags are fixed here; the Swift runner validates the
/// tree contents and both before/after tree digests are bound post-run.
fn builder_semantics(value: &Value) -> bool {
    value["schema_version"] == "kagiroi.containerization.boundary_policy_builder_input.v1"
        && value["role"] == "diagnostic_boundary_policy_builder_input"
        && false_flags(
            value,
            &[
                "runtime",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        )
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        repo: &Path,
        source: &str,
        command: Command,
        context: &ActiveContext<'_>,
        git: &Git,
        deadline: u64,
    ) -> Result<Self, Rejection> {
        use Rejection::*;
        if !data::hex64(source) || hostproc::monotonic_ms() >= deadline {
            return Err(InputIdentity);
        }
        let inputs =
            ObservedInputs::read(repo, source, &command, deadline).map_err(|_| InputIdentity)?;
        if !boot_semantics(inputs.boot()) || !builder_semantics(inputs.builder()) {
            return Err(InputIdentity);
        }
        if command.workload.root.as_os_str() != repo.join(workload_root(source)).as_os_str() {
            return Err(WorkloadRoot);
        }
        let workload = Self::workload(repo, source, &command.workload, context)
            .map_err(|_| WorkloadProducer)?;
        let runner = Self::runner(repo, source, &command, context).map_err(|_| ProducerReceipt)?;
        let mut session = Self {
            repo: repo.into(),
            source: source.into(),
            command,
            inputs,
            runner,
            workload,
            value: Value::Null,
            invalidated: Cell::new(false),
        };
        session.value = session.project().map_err(|_| InputIdentity)?;
        session
            .check_components(git, deadline)
            .map_err(|_| InputIdentity)?;
        Ok(session)
    }

    pub(super) fn runner(
        repo: &Path,
        source: &str,
        command: &Command,
        context: &ActiveContext<'_>,
    ) -> io::Result<Producer> {
        let path = repo.join(format!("{RUNNER}.kagiroi-build-receipt.json"));
        let blob = data::Blob::read(&path, RECEIPT_MAX, Some(0o600))?;
        let value = blob.json()?;
        if !data::keys(
            &value,
            &[
                "schema",
                "contract",
                "role",
                "source_generation",
                "binary_path",
                "binary_sha256",
                "binary_size",
                "build_action_id",
                "owner_episode_digest",
                "child_receipt_digest",
                "broker_result_path",
                "broker_result_digest",
                "broker_terminal_path",
                "broker_terminal_digest",
                "complete",
                "acceptance_eligible",
                "release_proof",
            ],
        ) || value["schema"]
            != "kagiroi.build_flight_broker.containerization_lifecycle_runner_producer.v1"
            || value["contract"] != "BuildFlightBrokerV1.ContainerizationLifecycleRunnerProducerV1"
            || value["role"] != "diagnostic_build_provenance"
            || value["source_generation"] != format!("sha256:{source}")
            || value["binary_path"] != RUNNER
            || value["binary_sha256"] != command.runner_digest
            || value["complete"] != true
            || !false_flags(&value, &["acceptance_eligible", "release_proof"])
        {
            return Err(invalid());
        }
        let action = value["build_action_id"].as_str().ok_or_else(invalid)?;
        let terminal = owner_terminal(repo, &value["broker_terminal_path"], Some(action))?;
        Producer::verify(
            context,
            producer::Kind::SwiftRunner,
            source,
            terminal,
            blob,
            value,
        )
    }

    fn workload(
        repo: &Path,
        source: &str,
        input: &Input,
        context: &ActiveContext<'_>,
    ) -> io::Result<Workload> {
        let root = data::Directory::private(&input.root)?;
        let manifest = data::Blob::read(&input.root.join("manifest.json"), 64 << 10, Some(0o400))?;
        if manifest.digest != input.digest {
            return Err(invalid());
        }
        let blob = data::Blob::read(&input.root.join("producer.json"), RECEIPT_MAX, Some(0o400))?;
        let value = blob.json()?;
        if value["manifest_sha256"] != input.digest
            || value["source_generation"] != format!("sha256:{source}")
        {
            return Err(invalid());
        }
        let action = value["action_id"]
            .as_str()
            .and_then(|v| v.strip_prefix("sha256:"))
            .ok_or_else(invalid)?;
        let terminal = owner_terminal(repo, &value["terminal_path"], Some(action))?;
        // The closed C1 reader re-reads the manifest and hashes every asset.
        let workload = Workload {
            manifest: manifest.hold()?,
            producer: Producer::verify(
                context,
                producer::Kind::BoundaryPolicyWorkload,
                source,
                terminal,
                blob,
                value,
            )?,
            root,
        };
        if !workload.root.unchanged() || !workload.manifest.unchanged() {
            return Err(invalid());
        }
        Ok(workload)
    }

    fn project(&self) -> io::Result<Value> {
        let references = self.inputs.references();
        let workload = &self.workload;
        let command: Vec<Value> = self.argv().into_iter().map(Value::from).collect();
        let mut value = json!({
            "schema":SCHEMA,"contract":CONTRACT,"required":true,"valid":true,
            "mode":Domain::new(MODE).name(),"workload":MODE,
            "execution_class":CLASS,"platform":"macos_aarch64",
            "execution_backend":"apple_containerization_vz",
            "containment_scope":CONTAINMENT_SCOPE,
            "host_descendant_containment_claim":false,
            "terminal_contract":TERMINAL_CONTRACT,
            "source_generation":format!("sha256:{}",self.source),
            "repo_root":self.repo,"command":command,
            "launcher":references["launcher"],"unsigned_runner":references["unsigned_runner"],
            "unsigned_runner_producer":self.runner.reference(),
            "boot_input":references["boot_input"],"builder_input":references["builder_input"],
            "workload_input":{"root":workload.root.path,
                "manifest":{"path":workload.manifest.blob.path,"digest":workload.manifest.blob.digest},
                "producer":workload.producer.reference()},
            "evidence_root":self.command.evidence,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        });
        value["projection_digest"] = json!(projection_digest(&value)?);
        Ok(value)
    }

    /// The exact launcher argv. Every element was parsed from the request by
    /// the policy grammar; nothing here is supplied by a projection record.
    fn argv(&self) -> Vec<String> {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let command = &self.command;
        let mut out = vec!["bash".into(), LAUNCHER.into(), FLAG.into()];
        out.extend([text(&command.runner), command.runner_digest.clone()]);
        for input in [&command.boot, &command.builder, &command.workload] {
            out.extend([text(&input.root), input.digest.clone()]);
        }
        out.push(text(&command.evidence));
        out
    }

    pub fn value(&self) -> Option<&Value> {
        (!self.value.is_null() && !self.invalidated.get()).then_some(&self.value)
    }
    pub fn source_generation(&self) -> &str {
        &self.source
    }
    /// The request argv must equal the session's exact launcher argv.
    pub fn same_command(&self, argv: &[Vec<u8>]) -> bool {
        let own = self.argv();
        own.len() == argv.len() && own.iter().zip(argv).all(|(a, b)| a.as_bytes() == b)
    }

    pub fn invocation_digest(&self, input: &crate::identity::Invocation<'_>) -> io::Result<String> {
        if self.invalidated.get() || !self.same_command(input.argv) {
            return Err(invalid());
        }
        let digest = self.value["projection_digest"]
            .as_str()
            .ok_or_else(invalid)?;
        crate::identity::containerization_invocation_digest(input, MODE, digest)
            .map_err(|_| invalid())
    }

    fn checked(&self, operation: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = operation();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }

    fn check_components(&self, git: &Git, deadline: u64) -> io::Result<()> {
        self.checked(|| {
            self.inputs.recheck_inputs(deadline)?;
            let workload = &self.workload;
            if !workload.root.unchanged() || !workload.manifest.unchanged() {
                return Err(invalid());
            }
            workload.producer.check()?;
            self.runner.check()?;
            self.final_fence(git, deadline)
        })
    }

    /// Full re-read of every original held input, producer and owner.
    pub fn unchanged(&self, git: &Git, deadline: u64) -> io::Result<()> {
        if self.value().is_none() {
            return Err(invalid());
        }
        self.check_components(git, deadline)
    }

    /// The effect fence: source generation plus the metadata of every held
    /// input after the last expensive observation; never a new baseline.
    pub fn effect_fence(&self, git: &Git, deadline: u64) -> io::Result<()> {
        self.checked(|| {
            if self.value.is_null() {
                return Err(invalid());
            }
            self.final_fence(git, deadline)
        })
    }

    fn final_fence(&self, git: &Git, deadline: u64) -> io::Result<()> {
        if hostproc::monotonic_ms() >= deadline
            || sourcegen::source_generation(git, &self.repo).map_err(|_| invalid())? != self.source
        {
            return Err(invalid());
        }
        self.inputs.metadata_unchanged(deadline)?;
        let workload = &self.workload;
        if !workload.root.unchanged() || !workload.manifest.metadata_unchanged() {
            return Err(invalid());
        }
        workload.producer.metadata()?;
        self.runner.metadata()?;
        if hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        Ok(())
    }

    /// The signed launch exists; the fresh evidence root may now appear.
    pub fn mark_launched(&self) {
        self.inputs.mark_launched();
    }
}

/// Domain-separated digest of the canonical projection without its digest.
pub fn projection_digest(value: &Value) -> io::Result<String> {
    let mut copy = value.clone();
    copy.as_object_mut()
        .ok_or_else(invalid)?
        .remove("projection_digest");
    let mut bytes = b"kagiroi.native_containerization_projection.v1\0".to_vec();
    bytes.extend(data::encode(&copy));
    Ok(crate::fsio::sha256_label(&bytes))
}

/// Checks a frozen projection record. Used by readers that never re-run the
/// producers.
pub fn validate_projection(value: &Value, source: &str) -> io::Result<()> {
    if value["schema"] != SCHEMA
        || value["contract"] != CONTRACT
        || value["required"] != true
        || value["valid"] != true
        || value["mode"] != Domain::new(MODE).name()
        || value["workload"] != json!(MODE)
        || value["execution_class"] != CLASS
        || value["containment_scope"] != CONTAINMENT_SCOPE
        || value["host_descendant_containment_claim"] != false
        || value["source_generation"] != format!("sha256:{source}")
        || !false_flags(
            value,
            &["acceptance_eligible", "release_proof", "direct_merge"],
        )
        || value["projection_digest"].as_str() != Some(projection_digest(value)?.as_str())
        || value["command"]
            .as_array()
            .is_none_or(|c| c.len() != COMMAND_LENGTH)
        || value.get("workload_input").is_none()
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    #[test]
    fn the_policy_names_the_one_workload_of_this_binary() {
        let policy = checkout_policy().policy;
        let shape = &policy
            .preexec
            .exact_command_shapes
            .containerization_lifecycle;
        assert_eq!(shape.class, CLASS);
        assert_eq!(shape.argv.len(), COMMAND_LENGTH);
        assert_eq!(shape.argv[2].value.as_deref(), Some(FLAG));
    }

    #[test]
    fn a_frozen_projection_is_bound_to_its_digest_source_and_workload() {
        let source = "a".repeat(64);
        let mut value = json!({"schema":SCHEMA,"contract":CONTRACT,"required":true,"valid":true,
            "mode":"boundary_policy_capture","workload":MODE,"execution_class":CLASS,
            "containment_scope":CONTAINMENT_SCOPE,"host_descendant_containment_claim":false,
            "source_generation":format!("sha256:{source}"),"command":vec!["x"; COMMAND_LENGTH],
            "workload_input":{},
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        value["projection_digest"] = json!(projection_digest(&value).unwrap());
        validate_projection(&value, &source).unwrap();
        assert!(validate_projection(&value, &"b".repeat(64)).is_err());
        let mut changed = value.clone();
        changed["evidence_root"] = json!("/tmp/elsewhere");
        assert!(validate_projection(&changed, &source).is_err());
        // Each of these keeps a correct digest of its own changed content.
        for (key, wrong) in [
            ("acceptance_eligible", json!(true)),
            ("host_descendant_containment_claim", json!(true)),
            ("workload", json!("surface_capture")),
            ("mode", json!("surface_capture")),
            ("execution_class", json!("authority-free-local-diagnostic")),
            ("command", json!(vec!["x"; COMMAND_LENGTH + 2])),
        ] {
            let mut wrong_value = value.clone();
            wrong_value[key] = wrong;
            wrong_value["projection_digest"] = json!(projection_digest(&wrong_value).unwrap());
            assert!(validate_projection(&wrong_value, &source).is_err(), "{key}");
        }
    }
}
