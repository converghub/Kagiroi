//! Same-run evidence of the VM command. Every receipt is read from the owner's
//! fixed evidence root, bound to its exact action, source, semantic environment
//! and owner episode, and held by file identity. None of this grants an
//! execution, a signal, acceptance or release authority.
mod boundary_policy;
use crate::{
    containerization_projection::{CLASS, Domain, MODE, session},
    hostproc,
    protected_assets::{Asset, Reader},
    protected_data as data,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub const SIGNED_RUNNER: &str = "kagiroi-containerization-execution-binding-diagnostic";
const RECORD_MAX: u64 = 1 << 20;
const EXECUTABLE_MAX: u64 = 512 << 20;
const RECEIPT: &str = "boundary_policy-capture.json";
const STATES: [&[&str]; 4] = [
    &["stopped", "running", "stopped"],
    &["stopped", "starting", "running", "stopped"],
    &["stopped", "running", "stopping", "stopped"],
    &["stopped", "starting", "running", "stopping", "stopped"],
];
fn invalid() -> io::Error {
    data::invalid("native_containerization_runtime_invalid_or_changed")
}
fn digest(value: &Value) -> bool {
    data::digest(value)
}
fn false_flags(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|k| value[*k] == false)
}
fn states(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        STATES.iter().any(|expected| {
            items.len() == expected.len() && items.iter().zip(*expected).all(|(a, b)| a == b)
        })
    })
}
fn ones(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|k| value[*k].as_u64() == Some(1))
}

/// Exact names directly under `path`; any extra or missing entry rejects.
fn exact_entries(path: &Path, expected: &[&str]) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name().into_string().map_err(|_| invalid())?;
        if !expected.contains(&name.as_str()) || !seen.insert(name) {
            return Err(invalid());
        }
    }
    if seen.len() != expected.len() {
        return Err(invalid());
    }
    Ok(())
}

/// Facts fixed by the original owner's frozen prebound and projection.
pub struct Expected<'a> {
    pub projection: &'a Value,
    pub action: &'a str,
    pub source: &'a str,
    pub semantic: &'a str,
    pub episode: &'a str,
}
impl Expected<'_> {
    fn validate(&self) -> io::Result<PathBuf> {
        session::validate_projection(self.projection, self.source)?;
        if !data::hex64(self.action)
            || !self
                .semantic
                .strip_prefix("sha256:")
                .is_some_and(data::hex64)
            || !self
                .episode
                .strip_prefix("sha256:")
                .is_some_and(data::hex64)
        {
            return Err(invalid());
        }
        let root = PathBuf::from(
            self.projection["evidence_root"]
                .as_str()
                .ok_or_else(invalid)?,
        );
        data::Directory::private(&root)?;
        Ok(root)
    }
}

fn binding_receipt(expected: &Expected<'_>, value: &Value, signed: &Asset) -> io::Result<()> {
    let projection = expected.projection;
    if !data::keys(
        value,
        &[
            "schema_version",
            "role",
            "action_id",
            "source_generation",
            "semantic_env_digest",
            "unsigned_build_product_sha256",
            "signed_self_sha256",
            "signed_self_size_bytes",
            "signed_self_mode",
            "signed_self_owner",
            "signed_self_links",
            "dynamic_cdhash_algorithm",
            "dynamic_cdhash",
            "static_cdhash_algorithm",
            "static_cdhash",
            "signing_identifier",
            "boot_materialization_record_sha256",
            "boot_root_tree_sha256_before",
            "boot_root_tree_sha256_after",
            "runtime",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || value["schema_version"] != "kagiroi.containerization.execution_input_binding.v1"
        || value["role"] != "diagnostic_execution_input_binding"
        || value["action_id"] != format!("sha256:{}", expected.action)
        || value["source_generation"] != format!("sha256:{}", expected.source)
        || value["semantic_env_digest"] != expected.semantic
        || value["unsigned_build_product_sha256"] != projection["unsigned_runner"]["digest"]
        || value["signed_self_sha256"] != signed.digest()
        || value["signed_self_size_bytes"] != signed.binding()["identity"]["size"]
        || value["signed_self_mode"] != 0o700
        || value["signed_self_owner"] != unsafe { libc::geteuid() }
        || value["signed_self_links"] != 1
        || value["dynamic_cdhash_algorithm"] != value["static_cdhash_algorithm"]
        || !value["dynamic_cdhash"].as_str().is_some_and(|v| {
            (40..=128).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        || value["static_cdhash"] != value["dynamic_cdhash"]
        || value["signing_identifier"]
            .as_str()
            .is_none_or(str::is_empty)
        || value["boot_materialization_record_sha256"] != projection["boot_input"]["record_digest"]
        || !digest(&value["boot_root_tree_sha256_before"])
        || value["boot_root_tree_sha256_before"] != value["boot_root_tree_sha256_after"]
        || !false_flags(
            value,
            &[
                "runtime",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
            ],
        )
    {
        return Err(invalid());
    }
    Ok(())
}

/// The common VM-lifecycle facts of every in-scope receipt: one start, one
/// stop, agent close, one create/start/wait/reap/delete of the workload
/// process, no kill, exit 0, terminal operation task and a stopped VM.
fn has_complete_lifecycle_observation(value: &Value) -> bool {
    states(&value["observed_states"])
        && ones(
            value,
            &[
                "start_call_count",
                "stop_call_count",
                "agent_close_call_count",
                "process_create_call_count",
                "process_start_call_count",
                "process_wait_call_count",
                "process_reap_observed_count",
                "process_delete_call_count",
            ],
        )
        && value["process_kill_call_count"].as_u64() == Some(0)
        && value["process_exit_code"].as_i64() == Some(0)
        && value["operation_task_terminal"] == true
        && value["workspace_cleanup_observed"] == true
        && value["status"] == "stopped_observed"
        && value["quarantined"] == false
}

/// What the Swift runner says about the run it just stopped.
fn capture_receipt(expected: &Expected<'_>, value: &Value) -> io::Result<()> {
    let projection = expected.projection;
    if value["schema"] != "kagiroi.containerization.boundary_policy_capture.v1"
        || value["role"] != "diagnostic_boundary_policy_vm_capture"
        || value["execution_class"] != CLASS
        || value["source_generation"] != format!("sha256:{}", expected.source)
        || value["action_id"] != format!("sha256:{}", expected.action)
        || value["semantic_env_digest"] != expected.semantic
        || value["owner_episode_digest"] != expected.episode
        || value["workload_manifest_sha256"] != projection["workload_input"]["manifest"]["digest"]
        || value["workload_producer_sha256"] != projection["workload_input"]["producer"]["digest"]
        || value["operation"] != "check boundary-policy"
        || !has_complete_lifecycle_observation(value)
        || value["agent_close_returned"] != true
        || value["process_delete_returned"] != true
        || value["input_tree_changes"] != json!([])
        || ![
            "input_trees_unchanged",
            "capture_valid",
            "passed",
            "runtime",
        ]
        .iter()
        .all(|k| value[*k] == true)
        || !false_flags(
            value,
            &["acceptance_eligible", "release_proof", "direct_merge"],
        )
    {
        return Err(invalid());
    }
    Ok(())
}

fn lifecycle_value(value: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "observed_states",
        "start_call_count",
        "stop_call_count",
        "agent_close_call_count",
        "process_create_call_count",
        "process_start_call_count",
        "process_wait_call_count",
        "process_kill_call_count",
        "process_reap_observed_count",
        "process_delete_call_count",
        "process_exit_code",
        "operation_task_terminal",
        "workspace_cleanup_observed",
        "status",
        "quarantined",
    ] {
        out.insert(key.into(), value[key].clone());
    }
    Value::Object(out)
}

/// Successful same-run evidence (held).
pub struct Runtime {
    assets: Vec<Asset>,
    value: Value,
}
impl Runtime {
    /// Publication-time read by the original owner after its controller wait.
    pub fn verify(expected: &Expected<'_>, deadline: u64) -> io::Result<Self> {
        let root = expected.validate()?;
        let mut reader = Reader::default();
        let mut assets = Vec::new();
        let signed = reader.read(&root.join(SIGNED_RUNNER), EXECUTABLE_MAX, false, deadline)?;
        if signed.binding()["identity"]["mode"]
            .as_u64()
            .map(|m| m & 0o7777)
            != Some(0o700)
        {
            return Err(invalid());
        }
        let binding = reader.read(
            &root.join("execution-binding.json"),
            RECORD_MAX,
            true,
            deadline,
        )?;
        binding_receipt(expected, &binding.json()?, &signed)?;
        let receipt = reader.read(&root.join(RECEIPT), RECORD_MAX, true, deadline)?;
        let raw = receipt.json()?;
        capture_receipt(expected, &raw)?;
        let check = boundary_policy::verify(
            expected,
            &root,
            &raw,
            binding.digest(),
            &mut reader,
            &mut assets,
            deadline,
        )?;
        let value = json!({
            "schema":"kagiroi.build_broker.native_containerization_runtime.v1",
            "contract":"NativeContainerizationRuntimeV1",
            "mode":Domain::new(MODE).name(),
            "workload":MODE,
            "projection_digest":expected.projection["projection_digest"],
            "action_id":format!("sha256:{}",expected.action),
            "source_generation":format!("sha256:{}",expected.source),
            "semantic_env_digest":expected.semantic,"owner_episode_digest":expected.episode,
            "execution_binding":{"path":binding.path(),"digest":binding.digest(),
                "dynamic_cdhash":binding.json()?["dynamic_cdhash"],
                "signing_identifier":binding.json()?["signing_identifier"]},
            "signed_controller":{"path":signed.path(),"digest":signed.digest()},
            "receipt":{"path":receipt.path(),"digest":receipt.digest()},
            "vm_lifecycle":lifecycle_value(&raw),"boundary_policy":check,
            "vm_stop_observed":true,"runtime_receipt_joined":true,"cleanup_complete":true,
            "host_descendant_containment_claim":false,"guest_workload_containment_claim":true,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        });
        assets.splice(0..0, [signed, binding, receipt]);
        let runtime = Self { assets, value };
        runtime.unchanged(deadline)?;
        Ok(runtime)
    }

    /// A later read of the recorded value: every byte is verified again.
    pub fn reopen(expected: &Expected<'_>, recorded: &Value, deadline: u64) -> io::Result<Self> {
        let runtime = Self::verify(expected, deadline)?;
        if runtime.value != *recorded {
            return Err(invalid());
        }
        Ok(runtime)
    }

    pub fn value(&self) -> &Value {
        &self.value
    }
    pub fn bindings(&self) -> Vec<Value> {
        self.assets.iter().map(Asset::binding).collect()
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        for asset in &self.assets {
            asset.unchanged(deadline)?;
        }
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        if hostproc::monotonic_ms() >= deadline
            || self.assets.iter().any(|a| !a.metadata_unchanged())
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Stop evidence for a failed owner. The runner writes its receipt
/// after `stop`/`delete` on every path it controls; when present it is held
/// and its counts are recorded. Its absence is recorded explicitly as
/// `vm_stop_observed=false`; a failure is never upgraded into success.
pub struct Stopped {
    asset: Option<Asset>,
    foreign: Option<Asset>,
    path: PathBuf,
    value: Value,
    invalidated: Cell<bool>,
    deadline: u64,
}
impl Stopped {
    pub fn open(expected: &Expected<'_>, deadline: u64) -> io::Result<Self> {
        let root = expected.validate()?;
        let path = root.join(RECEIPT);
        let mut reader = Reader::default();
        let asset = if crate::fsio::lexists(&path) {
            Some(reader.read(&path, RECORD_MAX, true, deadline)?)
        } else {
            None
        };
        let raw = asset.as_ref().map(Asset::json).transpose()?;
        // A receipt of another action (an evidence root that existed before
        // this owner's launch, which the launcher then refuses) is held as
        // foreign and never read as this run's stop evidence.
        let foreign = raw.as_ref().is_some_and(|v| {
            v["action_id"] != format!("sha256:{}", expected.action)
                || v["source_generation"] != format!("sha256:{}", expected.source)
        });
        let (asset, raw, foreign) = if foreign {
            (None, None, asset)
        } else {
            (asset, raw, None)
        };
        let stopped = raw.as_ref().is_some_and(|v| {
            v["observed_states"].as_array().and_then(|s| s.last()) == Some(&json!("stopped"))
                && v["stop_call_count"].as_u64() == Some(1)
                && v["quarantined"] == false
        });
        let value = json!({"schema":"kagiroi.build_broker.native_containerization_stopped.v1",
            "contract":"NativeContainerizationGuestStoppedV1",
            "workload":MODE,"source_generation":expected.projection["source_generation"],
            "action_id":format!("sha256:{}",expected.action),
            "projection_digest":expected.projection["projection_digest"],
            "stop_receipt_observed":asset.is_some(),
            "stop_receipt":asset.as_ref().map(|a| json!({"path":a.path(),"digest":a.digest()})),
            "foreign_receipt":foreign.as_ref().map(|a| json!({"path":a.path(),"digest":a.digest()})),
            "vm_lifecycle":raw.as_ref().map(lifecycle_value),
            "vm_stop_observed":stopped,"capture_success_proven":false,
            "host_descendant_containment_claim":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let stopped = Self {
            asset,
            foreign,
            path,
            value,
            invalidated: Cell::new(false),
            deadline,
        };
        stopped.check(deadline)?;
        Ok(stopped)
    }
    pub fn value(&self) -> &Value {
        &self.value
    }
    pub fn bindings(&self) -> Vec<Value> {
        self.asset
            .iter()
            .chain(&self.foreign)
            .map(Asset::binding)
            .collect()
    }
    pub(crate) fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        let deadline = deadline.min(self.deadline);
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = self
            .asset
            .iter()
            .chain(&self.foreign)
            .try_for_each(|a| a.unchanged(deadline))
            .and_then(|_| self.metadata_check(deadline));
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    pub fn metadata_check(&self, deadline: u64) -> io::Result<()> {
        let deadline = deadline.min(self.deadline);
        if self.invalidated.get()
            || hostproc::monotonic_ms() >= deadline
            || self.asset.iter().chain(&self.foreign).any(|a| !a.metadata_unchanged())
            // An absent receipt must stay absent: a late write is not adopted.
            || (self.asset.is_none() && self.foreign.is_none() && crate::fsio::lexists(&self.path))
        {
            self.invalidated.set(true);
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
