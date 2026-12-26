//! The exact five-output DocgenSourceTransitionV1 producer.
//! Publication is staged; source continuity is an explicit digest-bound edge.
//! A stopped owner is closed by its stale-owner recovery and a pending
//! publish journal by the next owner (`docgen_recovery`); neither reruns it.

use crate::{cargo_capsule, cargo_tool::CargoTool, fsio, gitio::Git, hostproc, sourcegen};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const OUTPUTS: [&str; 5] = [
    "docs/reference/traceability/doc-index.generated.yaml",
    "docs/reference/traceability/traceability-matrix.md",
    "docs/reference/traceability/interface-governance-matrix.md",
    "docs/reference/traceability/release-0.3.0-acceptance-matrix.md",
    "docs/reference/traceability/release-0.4.0-acceptance-matrix.md",
];
pub const COMMAND: [&str; 7] = [
    "cargo",
    "run",
    "--package",
    "xtask",
    "--",
    "docgen",
    "doc-index",
];
pub const CONTRACT: &str = "BuildFlightBrokerV1.DocgenSourceTransitionV1";
const MAX_TOTAL: usize = 64 << 20;
const JOURNAL_SCHEMA: &str = "kagiroi.build_flight_broker.docgen_publish_journal.v1";

#[cfg(test)]
#[path = "docgen_tests.rs"]
mod tests;

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn encoded(value: &Value) -> Vec<u8> {
    format!("{}\n", fsio::canonical_json(value)).into_bytes()
}
fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn keys(value: &Value, expected: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|v| v.len() == expected.len() && expected.iter().all(|k| v.contains_key(*k)))
}
pub fn exact(command: &[Vec<u8>]) -> bool {
    command
        .iter()
        .map(Vec::as_slice)
        .eq(COMMAND.iter().map(|v| v.as_bytes()))
}
pub fn tracked_regular(git: &Git, root: &Path) -> bool {
    OUTPUTS.iter().all(|path| {
        git.stdout(root, &["ls-files", "--error-unmatch", "--", path])
            .is_some()
            && git.stdout(root, &["ls-files", "-v", "--", path])
                == Some(format!("H {path}\n").into_bytes())
            && fs::symlink_metadata(root.join(path))
                .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
    })
}
fn clean(git: &Git, root: &Path) -> bool {
    let mut staged = vec!["diff", "--quiet", "--cached", "--"];
    staged.extend(OUTPUTS);
    let mut unstaged = vec!["diff", "--quiet", "--"];
    unstaged.extend(OUTPUTS);
    let mut untracked = vec!["ls-files", "--others", "--exclude-standard", "--"];
    untracked.extend(OUTPUTS);
    git.output(root, &staged)
        .is_some_and(|r| r.status.success())
        && git
            .output(root, &unstaged)
            .is_some_and(|r| r.status.success())
        && git.stdout(root, &untracked).is_some_and(|v| v.is_empty())
}
fn generation(git: &Git, root: &Path) -> io::Result<String> {
    sourcegen::source_generation(git, root).map_err(|e| invalid(e.0))
}
fn protected(git: &Git, root: &Path) -> io::Result<String> {
    sourcegen::docgen_protected_generation(git, root, &OUTPUTS).map_err(|e| invalid(e.0))
}

#[derive(Clone)]
struct Image {
    state: Value,
    payload: Vec<u8>,
}
fn image(path: &Path, root: &Path, maximum: usize) -> io::Result<Image> {
    if !path.is_absolute() || !path.starts_with(root) || fs::canonicalize(path)? != path {
        return Err(invalid("docgen_noncanonical_path"));
    }
    let m = fs::symlink_metadata(path)?;
    let payload = fsio::stable_read(path, maximum, &[m.nlink()], None)?;
    if fs::symlink_metadata(path)?.mode() != m.mode() {
        return Err(invalid("docgen_file_mode_changed"));
    }
    Ok(Image {
        state: json!({"type":"file","size":payload.len(),"sha256":fsio::sha256_hex(&payload),"mode":m.mode() & 0o7777}),
        payload,
    })
}
fn snapshot(root: &Path) -> io::Result<BTreeMap<String, Image>> {
    let mut result = BTreeMap::new();
    let mut total = 0;
    for relative in OUTPUTS {
        let value = image(&root.join(relative), root, MAX_TOTAL)?;
        total += value.payload.len();
        if total > MAX_TOTAL {
            return Err(invalid("docgen_transaction_size_limit_exceeded"));
        }
        result.insert(relative.into(), value);
    }
    Ok(result)
}
fn states(images: &BTreeMap<String, Image>) -> Value {
    json!({"schema":"kagiroi.build_flight_broker.docgen_output_state.v1","paths":images.iter().map(|(p,v)|(p.clone(),v.state.clone())).collect::<BTreeMap<_,_>>()})
}
fn atomic_json(path: &Path, value: &Value) -> io::Result<()> {
    fsio::atomic_write(path, &encoded(value), ".docgen-json.")?;
    fsio::fsync_dir(
        path.parent()
            .ok_or_else(|| invalid("docgen_missing_parent"))?,
    )
}

/// Uninstalled target temps are removed only while their exact inode remains.
/// The durable journal/preimages are retained independently of these temps.
struct TargetTemp {
    path: PathBuf,
    identity: (u64, u64),
    installed: std::cell::Cell<bool>,
}
impl TargetTemp {
    fn new(target: &Path, bytes: &[u8], mode: u32) -> io::Result<Self> {
        let token = hostproc::random_hex(16).ok_or_else(|| invalid("docgen_random_unavailable"))?;
        let path = target
            .parent()
            .ok_or_else(|| invalid("docgen_target_parent_missing"))?
            .join(format!(".docgen-publish.{token}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let m = file.metadata()?;
        let result = Self {
            path,
            identity: (m.dev(), m.ino()),
            installed: std::cell::Cell::new(false),
        };
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(bytes)?;
        crate::fsio::sync_file(&file)?;
        Ok(result)
    }
    fn install(&self, target: &Path) -> io::Result<()> {
        if fsio::device_inode(&self.path)? != self.identity {
            return Err(invalid("docgen_target_temp_changed"));
        }
        fs::rename(&self.path, target)?;
        self.installed.set(true);
        fsio::fsync_dir(
            target
                .parent()
                .ok_or_else(|| invalid("docgen_target_parent_missing"))?,
        )
    }
}
impl Drop for TargetTemp {
    fn drop(&mut self) {
        if fsio::device_inode(&self.path).ok() == Some(self.identity) {
            let _ = fs::remove_file(&self.path);
            if let Some(parent) = self.path.parent() {
                let _ = fsio::fsync_dir(parent);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Evidence {
    pub tool: Value,
    pub transition: Value,
    pub stage: Value,
}
impl Default for Evidence {
    fn default() -> Self {
        Self {
            tool: json!({"schema":"kagiroi.build_flight_broker.cargo_tool_identity.v1","trusted":false}),
            transition: json!({"accepted":false,"contract":"not_applicable","receipt_path":"","receipt_digest":""}),
            stage: json!({"status":"not_applicable","path":"","digest":""}),
        }
    }
}

pub struct Session {
    pub root: PathBuf,
    pub flight: PathBuf,
    pub owner: PathBuf,
    pub tool: CargoTool,
    pub capsule: cargo_capsule::Capsule,
    pub evidence: Evidence,
    pub source_after: String,
    pub stable: bool,
    stage: PathBuf,
    pre_path: PathBuf,
    post_path: PathBuf,
    transition_path: PathBuf,
    publish_path: PathBuf,
    journal_path: PathBuf,
    source_before: String,
    protected_before: String,
    pre: BTreeMap<String, Image>,
    clean_before: bool,
    journal: Option<Value>,
    journal_write_uncertain: bool,
    publication: Value,
}
#[derive(Debug)]
pub enum PreparationError {
    Outputs,
    Source(io::Error),
    Stage(io::Error),
}
impl PreparationError {
    pub fn verdict(&self) -> (&'static str, i32) {
        match self {
            Self::Outputs => ("docgen_outputs_not_tracked_regular", 78),
            Self::Source(_) => ("docgen_source_state_capture_failed", 74),
            Self::Stage(_) => ("docgen_stage_directory_creation_failed", 73),
        }
    }
}
impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        root: &Path,
        flight: &Path,
        owner: &Path,
        tool: CargoTool,
        action: &str,
        epoch: u64,
        nonce: &str,
        source: &str,
        policy: &str,
    ) -> Self {
        let publish_path = flight.join("docgen-stage-publish.json");
        let evidence = Evidence {
            tool: tool.value.clone(),
            stage: json!({"status":"not_applicable","path":publish_path,"digest":""}),
            ..Evidence::default()
        };
        Self {
            root: root.into(),
            flight: flight.into(),
            owner: owner.into(),
            tool,
            capsule: cargo_capsule::Capsule::new(
                owner, flight, action, epoch, nonce, source, policy,
            ),
            evidence,
            source_after: source.into(),
            stable: false,
            stage: flight.join(format!("docgen-stage-{nonce}")),
            pre_path: flight.join("docgen-output-state-before.json"),
            post_path: flight.join("docgen-output-state-after.json"),
            transition_path: flight.join("docgen-source-transition.json"),
            publish_path,
            journal_path: flight.join("docgen-transaction/journal.json"),
            source_before: source.into(),
            protected_before: String::new(),
            pre: BTreeMap::new(),
            clean_before: false,
            journal: None,
            journal_write_uncertain: false,
            publication: Value::Null,
        }
    }
    pub fn prepare(&mut self, git: &Git) -> Result<(), PreparationError> {
        if !tracked_regular(git, &self.root) {
            return Err(PreparationError::Outputs);
        }
        self.clean_before = clean(git, &self.root);
        self.protected_before = protected(git, &self.root).map_err(PreparationError::Source)?;
        self.pre = snapshot(&self.root).map_err(PreparationError::Source)?;
        atomic_json(&self.pre_path, &states(&self.pre)).map_err(PreparationError::Source)?;
        fsio::create_private_dirs(&self.stage).map_err(PreparationError::Stage)?;
        if fs::read_dir(&self.stage)
            .map_err(PreparationError::Stage)?
            .next()
            .is_some()
        {
            return Err(PreparationError::Stage(invalid("docgen_stage_not_empty")));
        }
        Ok(())
    }
    pub fn command(&self) -> Vec<Vec<u8>> {
        let mut command: Vec<_> = COMMAND.iter().map(|v| v.as_bytes().to_vec()).collect();
        use std::os::unix::ffi::OsStrExt;
        command.extend([
            b"--out".to_vec(),
            self.stage
                .join("doc-index.generated.yaml")
                .as_os_str()
                .as_bytes()
                .to_vec(),
            b"--matrix-out".to_vec(),
            self.stage
                .join("traceability-matrix.md")
                .as_os_str()
                .as_bytes()
                .to_vec(),
        ]);
        command
    }
    fn write_journal(&mut self, next: Value) -> io::Result<()> {
        if let Some(previous) = &self.journal {
            if fsio::stable_read(&self.journal_path, 1 << 20, &[1], Some(0o600))?
                != encoded(previous)
            {
                return Err(invalid("docgen_journal_changed"));
            }
        }
        self.journal_write_uncertain = true;
        atomic_json(&self.journal_path, &next)?;
        self.journal = Some(next);
        self.journal_write_uncertain = false;
        Ok(())
    }
    pub fn publication_incomplete(&self) -> bool {
        self.journal_write_uncertain
            || self.journal.as_ref().is_some_and(|j| {
                !matches!(
                    j["phase"].as_str(),
                    Some("rolled_back" | "broker_committed")
                )
            })
    }
    fn stage_result(&mut self) -> io::Result<()> {
        atomic_json(&self.publish_path, &self.publication)?;
        self.evidence.stage = json!({"status":self.publication["status"],"path":self.publish_path,"digest":fsio::hash_file(&self.publish_path)?});
        Ok(())
    }
    fn publish(&mut self) -> io::Result<()> {
        self.publish_with(|_, _| Ok(()))
    }
    fn publish_with(
        &mut self,
        mut before_install: impl FnMut(usize, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.publication = json!({"schema":"kagiroi.build_flight_broker.docgen_stage_publish.v1","status":"invalid","published":false,
            "outputs_clean_before":self.clean_before,"changed_paths":[],"rollback_attempted":false,"rollback_complete":true,"acceptance_eligible":false,"release_proof":false});
        let attempt = self.publish_inner(&mut before_install);
        if let Err(error) = &attempt {
            if self.publication["status"] == "invalid" {
                self.publication["error_class"] = json!(format!("{:?}", error.kind()));
                self.publication["error_reason"] = json!(error.to_string());
            }
        }
        self.stage_result()?;
        attempt
    }
    fn publish_inner(
        &mut self,
        before_install: &mut impl FnMut(usize, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if cargo_capsule::read_record(&self.pre_path)?.0 != encoded(&states(&self.pre)) {
            return Err(invalid("docgen_pre_state_record_changed"));
        }
        let mut expected: Vec<_> = OUTPUTS
            .iter()
            .map(|p| Path::new(p).file_name().unwrap().to_os_string())
            .collect();
        let mut actual: Vec<_> = fs::read_dir(&self.stage)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<io::Result<_>>()?;
        expected.sort();
        actual.sort();
        if actual != expected {
            return Err(invalid("docgen_staged_output_roster_invalid"));
        }
        let current = snapshot(&self.root)?;
        if states(&current) != states(&self.pre) {
            return Err(invalid("docgen_preimage_changed"));
        }
        let mut staged = BTreeMap::new();
        let mut total = current.values().map(|v| v.payload.len()).sum::<usize>();
        for relative in OUTPUTS {
            let mut item = image(
                &self.stage.join(Path::new(relative).file_name().unwrap()),
                &self.stage,
                MAX_TOTAL,
            )?;
            total += item.payload.len();
            if total > MAX_TOTAL {
                return Err(invalid("docgen_transaction_size_limit_exceeded"));
            }
            item.state["mode"] = current[relative].state["mode"].clone();
            staged.insert(relative.to_string(), item);
        }
        let changed: Vec<_> = staged
            .iter()
            .filter(|(p, v)| v.state != current[*p].state)
            .map(|(p, _)| p.clone())
            .collect();
        self.publication["changed_paths"] = json!(changed);
        self.publication["pre_state_digest"] = json!(fsio::hash_file(&self.pre_path)?);
        self.publication["staged_outputs"] = Value::Array(
            OUTPUTS
                .iter()
                .map(|path| {
                    let mut v = staged[*path].state.clone();
                    v["path"] = json!(path);
                    v
                })
                .collect(),
        );
        if changed.is_empty() {
            self.publication["status"] = json!("unchanged");
            return Ok(());
        }
        if !self.clean_before {
            self.publication["status"] = json!("dirty_preimage_mismatch");
            return Ok(());
        }
        let preimages = self.journal_path.parent().unwrap().join("preimages");
        fsio::create_private_dirs(&preimages)?;
        let mut records = BTreeMap::new();
        for relative in &changed {
            let backup = preimages.join(Path::new(relative).file_name().unwrap());
            let pre = &current[relative];
            TargetTemp::new(
                &backup,
                &pre.payload,
                pre.state["mode"].as_u64().unwrap() as u32,
            )?
            .install(&backup)?;
            if image(&backup, &preimages, MAX_TOTAL)?.state != pre.state {
                return Err(invalid("docgen_preimage_backup_changed"));
            }
            let mut value = pre.state.clone();
            value["backup_path"] = json!(backup);
            value["backup_sha256"] = pre.state["sha256"].clone();
            records.insert(relative.clone(), value);
        }
        let mut prepared = BTreeMap::new();
        for relative in &changed {
            let item = &staged[relative];
            prepared.insert(
                relative.clone(),
                TargetTemp::new(
                    &self.root.join(relative),
                    &item.payload,
                    item.state["mode"].as_u64().unwrap() as u32,
                )?,
            );
        }
        let mut journal = json!({"schema":JOURNAL_SCHEMA,"phase":"prepared","repo_root":self.root,
            "broker_result_path":self.owner.join("result.json"),"broker_publication_path":self.owner.join("publication.json"),
            "broker_owner_artifacts_root":self.owner.ancestors().nth(2).unwrap(),"changed_paths":changed,"replaced_paths":[],
            "pre":records,"post":changed.iter().map(|p|(p.clone(),staged[p].state.clone())).collect::<BTreeMap<_,_>>(),"acceptance_eligible":false,"release_proof":false});
        self.write_journal(journal.clone())?;
        let mut attempted = Vec::new();
        let mut replaced = Vec::new();
        let result = (|| -> io::Result<()> {
            for (index, relative) in changed.iter().enumerate() {
                let target = self.root.join(relative);
                attempted.push(relative.clone()); // rename may succeed before a directory fsync error.
                before_install(index, &target)?;
                if image(&target, &self.root, MAX_TOTAL)?.state != current[relative].state {
                    return Err(invalid("docgen_target_changed_before_publish"));
                }
                let installed = prepared[relative].install(&target);
                if prepared[relative].installed.get() {
                    replaced.push(relative.clone());
                }
                installed?;
                journal["phase"] = json!("publishing");
                journal["replaced_paths"] = json!(replaced);
                self.write_journal(journal.clone())?;
            }
            for relative in &changed {
                if image(&self.root.join(relative), &self.root, MAX_TOTAL)?.state
                    != staged[relative].state
                {
                    return Err(invalid("docgen_published_output_changed"));
                }
            }
            journal["phase"] = json!("outputs_published_pending_broker");
            self.write_journal(journal.clone())?;
            Ok(())
        })();
        if let Err(error) = result {
            self.publication["status"] = json!("publish_failed");
            self.publication["error_class"] = json!(format!("{:?}", error.kind()));
            self.publication["error_reason"] = json!(error.to_string());
            self.publication["rollback_attempted"] = json!(!attempted.is_empty());
            let mut complete = true;
            for relative in attempted.iter().rev() {
                let target = self.root.join(relative);
                let pre = &current[relative];
                let rollback = (|| -> io::Result<()> {
                    let observed = image(&target, &self.root, MAX_TOTAL)?.state;
                    if observed == pre.state {
                        return Ok(());
                    }
                    if observed != staged[relative].state
                        || !replaced.contains(relative)
                        || fsio::device_inode(&target)? != prepared[relative].identity
                    {
                        return Err(invalid("docgen_foreign_output_preserved"));
                    }
                    TargetTemp::new(
                        &target,
                        &pre.payload,
                        pre.state["mode"].as_u64().unwrap() as u32,
                    )?
                    .install(&target)?;
                    if image(&target, &self.root, MAX_TOTAL)?.state != pre.state {
                        return Err(invalid("docgen_rollback_verification_failed"));
                    }
                    Ok(())
                })();
                complete &= rollback.is_ok();
            }
            self.publication["rollback_complete"] = json!(complete);
            journal["phase"] = json!(if complete {
                "rolled_back"
            } else {
                "rollback_incomplete"
            });
            journal["replaced_paths"] = json!(replaced);
            self.write_journal(journal)?;
            return Err(error);
        }
        self.publication["status"] = json!("published");
        self.publication["published"] = json!(true);
        self.publication["journal_path"] = json!(self.journal_path);
        self.publication["journal_digest"] = json!(fsio::hash_file(&self.journal_path)?);
        Ok(())
    }

    /// The child has ended and its session/capsule custody has been closed.
    /// Any error leaves continuity false; staged outputs never become an
    /// implicit exception to the source fence.
    pub fn finish_outputs(
        &mut self,
        git: &Git,
        invocation: &str,
        singleflight: &str,
        child_path: &Path,
        child_digest: &str,
        successful: bool,
    ) -> io::Result<()> {
        let result = self.finish_outputs_inner(
            git,
            invocation,
            singleflight,
            child_path,
            child_digest,
            successful,
        );
        if let Err(error) = &result {
            self.stable = false;
            self.evidence.transition = Evidence::default().transition;
            self.source_after = generation(git, &self.root).unwrap_or_else(|_| "invalid".into());
            let record = json!({"schema":"kagiroi.build_broker.docgen_source_decision.v1","contract":CONTRACT,
                "blocked":true,"blocking_reason":"docgen_source_transition_rejected","source_before":self.source_before,
                "source_after":self.source_after,"protected_before":self.protected_before,"stage_publish":self.evidence.stage,
                "error_kind":format!("{:?}",error.kind()),"detail":error.to_string(),"publication_incomplete":self.publication_incomplete(),
                "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
            let _ = fsio::publish_fixed(
                &self.owner.join("docgen-source-decision.json"),
                &self.owner.join(".docgen-source-decision.stage.json"),
                &self.owner.join(".docgen-source-decision.write.json"),
                &encoded(&record),
            );
        }
        result
    }
    fn finish_outputs_inner(
        &mut self,
        git: &Git,
        invocation: &str,
        singleflight: &str,
        child_path: &Path,
        child_digest: &str,
        successful: bool,
    ) -> io::Result<()> {
        self.source_after = generation(git, &self.root)?;
        if !successful
            || self.capsule.incomplete()
            || self.capsule.digest.is_empty()
            || self.source_after != self.source_before
            || protected(git, &self.root)? != self.protected_before
            || !tracked_regular(git, &self.root)
            || !self.tool.still_matches()
        {
            return Err(invalid("docgen_child_or_source_fence_invalid"));
        }
        successful_child(child_path, child_digest)?;
        self.publish()?;
        self.source_after = generation(git, &self.root)?;
        let after = snapshot(&self.root)?;
        atomic_json(&self.post_path, &states(&after))?;
        if protected(git, &self.root)? != self.protected_before {
            return Err(invalid("docgen_protected_source_changed"));
        }
        match self.publication["status"].as_str() {
            Some("unchanged") if self.source_after == self.source_before => {}
            Some("published") if self.clean_before => {
                if !hex64(invocation)
                    || !hex64(singleflight)
                    || !hex64(child_digest)
                    || !hex64(&self.source_after)
                {
                    return Err(invalid("docgen_transition_identity_invalid"));
                }
                let changed: Vec<_> = OUTPUTS
                    .iter()
                    .filter(|p| self.pre[**p].state != after[**p].state)
                    .map(|p| p.to_string())
                    .collect();
                let mut changed = changed;
                changed.sort();
                if changed.is_empty() || self.publication["changed_paths"] != json!(changed) {
                    return Err(invalid("docgen_transition_delta_invalid"));
                }
                let core = json!({"normalized_action_digest":format!("sha256:{invocation}"),"source_before":format!("sha256:{}",self.source_before),
                    "source_after":format!("sha256:{}",self.source_after),"protected_before":format!("sha256:{}",self.protected_before),
                    "protected_after":format!("sha256:{}",self.protected_before),"outputs_clean_before":true,"allowed_paths":OUTPUTS,
                    "changed_paths":changed,"outputs":output_records(&after),"child_receipt_digest":format!("sha256:{child_digest}"),
                    "stage_publish_receipt_digest":format!("sha256:{}",self.evidence.stage["digest"].as_str().unwrap_or("")),
                    "cargo_tool_identity_digest":self.tool.digest,"singleflight_identity_digest":format!("sha256:{singleflight}"),
                    "finite_timeout_required":true,"deadline_exceeded":false,"process_group_survivor_detected":false});
                let mut transition = core.clone();
                for (key, value) in [
                    (
                        "schema",
                        json!("kagiroi.build_flight_broker.docgen_source_transition.v1"),
                    ),
                    ("contract", json!(CONTRACT)),
                    ("authorized", json!(true)),
                    ("normalized_action", json!(COMMAND.join(" "))),
                    (
                        "transition_binding_digest",
                        json!(fsio::sha256_label(fsio::canonical_json(&core).as_bytes())),
                    ),
                    (
                        "child_receipt",
                        json!({"path":child_path,"digest":format!("sha256:{child_digest}"),"verified":true}),
                    ),
                    (
                        "stage_publish_receipt",
                        json!({"path":self.publish_path,"digest":core["stage_publish_receipt_digest"],"verified":true}),
                    ),
                    ("source_continuity_accepted", json!(true)),
                    ("acceptance_eligible", json!(false)),
                    ("release_proof", json!(false)),
                ] {
                    transition[key] = value;
                }
                atomic_json(&self.transition_path, &transition)?;
                self.evidence.transition = json!({"accepted":true,"contract":CONTRACT,"receipt_path":self.transition_path,"receipt_digest":fsio::hash_file(&self.transition_path)?});
            }
            _ => return Err(invalid("docgen_stage_publication_rejected")),
        }
        if !self.recheck(git) {
            return Err(invalid("docgen_publication_inputs_changed"));
        }
        self.stable = true;
        Ok(())
    }
    pub fn recheck(&self, git: &Git) -> bool {
        tracked_regular(git, &self.root)
            && self.tool.still_matches()
            && generation(git, &self.root).is_ok_and(|s| s == self.source_after)
            && protected(git, &self.root).is_ok_and(|s| s == self.protected_before)
    }
    pub fn revoke(&mut self) {
        self.stable = false;
        self.evidence.transition = Evidence::default().transition;
    }
    /// Seal this completed owner only. Interrupted/foreign recovery remains a
    /// distinct lane and never enters through this method.
    pub fn commit(&mut self, git: &Git, singleflight: &str) -> io::Result<()> {
        if !self.stable || !self.recheck(git) {
            return Err(invalid("docgen_commit_source_changed"));
        }
        let (_, terminal) = read_document(&self.owner.join("terminal.json"))?;
        let (_, result) = read_document(&self.owner.join("result.json"))?;
        if result["docgen_stage_publish"] != self.evidence.stage
            || result["authorized_source_transition"] != self.evidence.transition
            || result["docgen_cargo_tool_identity"] != self.tool.value
        {
            return Err(invalid("docgen_commit_result_changed"));
        }
        validate_bundle_inner(
            git,
            &self.root,
            &self.owner,
            &self.flight,
            &terminal,
            &result,
            singleflight,
            CommitFrontier::Pending,
            // The live owner seals itself under the current policy.
            crate::native_supervision::PolicyRule::Current,
        )?;
        if let Some(mut journal) = self.journal.clone() {
            if journal["phase"] != "outputs_published_pending_broker" {
                return Err(invalid("docgen_commit_frontier_invalid"));
            }
            journal["phase"] = json!("broker_committed");
            self.write_journal(journal)?;
        }
        if !self.recheck(git) {
            return Err(invalid("docgen_source_changed_after_commit"));
        }
        Ok(())
    }
}

fn output_records(images: &BTreeMap<String, Image>) -> Value {
    Value::Array(OUTPUTS.iter().map(|p|json!({"path":p,"sha256":images[*p].state["sha256"],"size":images[*p].state["size"],"mode":images[*p].state["mode"]})).collect())
}
fn read_document(path: &Path) -> io::Result<(Vec<u8>, Value)> {
    let payload = fsio::stable_read(path, 16 << 20, &[1], Some(0o600))?;
    let value = serde_json::from_slice(&payload).map_err(|_| invalid("docgen_document_invalid"))?;
    Ok((payload, value))
}
fn successful_child(path: &Path, digest: &str) -> io::Result<Vec<u8>> {
    let (payload, child) = read_document(path)?;
    if !hex64(digest)
        || fsio::sha256_hex(&payload) != digest
        || child["schema"] != "kagiroi.build_singleflight.v1"
        || child["status"] != "done"
        || child["blocked"] != false
        || child["exit_code"] != 0
        || child["timed_out"] != false
        || child["timing_v1"]["deadline_exceeded"] != false
        || child["execution_v1"]["wrapped_command_exit_code"] != 0
        || child["execution_v1"]["wrapper_exit_code"] != 0
        || !child["timeout_secs"].as_u64().is_some_and(|n| n > 0)
    {
        return Err(invalid("docgen_child_receipt_invalid"));
    }
    Ok(payload)
}

enum CommitFrontier {
    Pending,
    Committed,
}
pub struct Verified {
    pub evidence: Evidence,
    pub components: Vec<Vec<u8>>,
}
#[allow(clippy::too_many_arguments)]
pub fn validate_bundle(
    git: &Git,
    root: &Path,
    owner: &Path,
    flight: &Path,
    terminal: &Value,
    result: &Value,
    singleflight: &str,
) -> io::Result<Verified> {
    validate_bundle_inner(
        git,
        root,
        owner,
        flight,
        terminal,
        result,
        singleflight,
        CommitFrontier::Committed,
        crate::native_supervision::PolicyRule::Current,
    )
}

/// `validate_bundle`, or with `pending_allowed` the same bundle whose owner
/// sealed TerminalV2 but stopped before it committed its own journal. The
/// pending frontier is never adopted; only stale recovery reads it before it
/// finalizes the journal with the bash recovery edge. `rule` names the broker
/// policy the Cargo capsule must carry.
#[allow(clippy::too_many_arguments)]
pub fn validate_bundle_at(
    git: &Git,
    root: &Path,
    owner: &Path,
    flight: &Path,
    terminal: &Value,
    result: &Value,
    singleflight: &str,
    pending_allowed: bool,
    rule: crate::native_supervision::PolicyRule,
) -> io::Result<Verified> {
    let frontier = if pending_allowed
        && cargo_capsule::read_record(&flight.join("docgen-transaction/journal.json"))
            .is_ok_and(|(_, journal)| journal["phase"] == "outputs_published_pending_broker")
    {
        CommitFrontier::Pending
    } else {
        CommitFrontier::Committed
    };
    validate_bundle_inner(
        git,
        root,
        owner,
        flight,
        terminal,
        result,
        singleflight,
        frontier,
        rule,
    )
}

fn valid_states(value: &Value) -> bool {
    keys(value, &["schema", "paths"])
        && value["schema"] == "kagiroi.build_flight_broker.docgen_output_state.v1"
        && keys(&value["paths"], &OUTPUTS)
        && OUTPUTS.iter().all(|p| {
            let v = &value["paths"][*p];
            keys(v, &["type", "size", "sha256", "mode"])
                && v["type"] == "file"
                && v["sha256"].as_str().is_some_and(hex64)
                && v["size"].as_u64().is_some_and(|s| s <= MAX_TOTAL as u64)
                && v["mode"].as_u64().is_some_and(|m| m <= 0o7777)
        })
}
fn read_state(path: &Path) -> io::Result<(Vec<u8>, Value)> {
    let record = cargo_capsule::read_record(path)?;
    if !valid_states(&record.1) {
        return Err(invalid("docgen_output_state_invalid"));
    }
    Ok(record)
}
/// The caller separately validates the TerminalV2 envelope and native process
/// custody. This validator binds the additional file-publication edge and is
/// shared by owner adoption and the existing-reader integration tests.
#[allow(clippy::too_many_arguments)]
fn validate_bundle_inner(
    git: &Git,
    root: &Path,
    owner: &Path,
    flight: &Path,
    terminal: &Value,
    result: &Value,
    singleflight: &str,
    frontier: CommitFrontier,
    rule: crate::native_supervision::PolicyRule,
) -> io::Result<Verified> {
    let action = terminal["action_id"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("docgen_owner_action_invalid"))?;
    let epoch = terminal["lease_epoch"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("docgen_owner_epoch_invalid"))?;
    let nonce = terminal["owner_nonce"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("docgen_owner_nonce_invalid"))?;
    let before = result["source_generation"]["before"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("docgen_source_before_invalid"))?;
    let after = result["source_generation"]["after"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("docgen_source_after_invalid"))?;
    let invocation = result["action_identity"]["invocation_digest"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or_else(|| invalid("docgen_invocation_invalid"))?;
    let semantic = result["action_identity"]["semantic_env_digest"]
        .as_str()
        .ok_or_else(|| invalid("docgen_semantic_identity_missing"))?;
    if !hex64(singleflight)
        || flight.file_name().and_then(|s| s.to_str()) != Some(action)
        || owner
            != root
                .join("out/run/build-broker/owner-artifacts-v2")
                .join(action)
                .join(format!("{epoch}.{nonce}"))
        || result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["command"] != json!(COMMAND)
        || result["status"] != "done"
        || result["blocked"] != false
        || result["acceptance_eligible"] != false
        || result["release_proof"] != false
        || result["publication_complete"] != false
        || result["lease"]["epoch"] != epoch
        || result["lease"]["owner_nonce"] != nonce
        || result["action_identity"]["digest"] != action
        || crate::identity::action_id(
            before,
            invocation,
            semantic,
            "authority-free-local-diagnostic",
        ) != action
        || result["action_identity"]["execution_class"] != "authority-free-local-diagnostic"
        || result["request_metadata"]["execution_class"] != "authority-free-local-diagnostic"
        || result["source_generation"]
            != json!({"algorithm":"sha256","before":before,"after":after,"unchanged":before==after,"stable":true,"continuity_accepted":true})
        || terminal["schema"] != "kagiroi.build_flight_broker.terminal.v2"
        || terminal["contract"] != "BuildFlightBrokerTerminalV2"
        || terminal["source_generation"] != after
        || terminal["role"] != "owner"
        || terminal["complete"] != true
        || terminal["acceptance_eligible"] != false
        || terminal["release_proof"] != false
        || terminal["verdict"]
            != json!({"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
        || terminal["captured_stdout_control_terminal"]
            != json!({"required":false,"path":"","digest":"","transaction_identity":""})
    {
        return Err(invalid("docgen_owner_binding_invalid"));
    }
    let result_path = owner.join("result.json");
    let publication_path = owner.join("publication.json");
    let (result_bytes, recorded_result) = read_document(&result_path)?;
    let (publication_bytes, publication) = read_document(&publication_path)?;
    if recorded_result != *result
        || terminal["owner_artifacts"]
            != json!({"required":true,"result_path":result_path,
        "result_digest":fsio::sha256_label(&result_bytes),"publication_path":publication_path,"publication_digest":fsio::sha256_label(&publication_bytes)})
    {
        return Err(invalid("docgen_result_digest_binding_invalid"));
    }
    let transition_ref = &result["authorized_source_transition"];
    if !keys(
        transition_ref,
        &["accepted", "contract", "receipt_path", "receipt_digest"],
    ) {
        return Err(invalid("docgen_transition_reference_invalid"));
    }
    if publication
        != json!({"schema":"kagiroi.build_flight_broker.publication.v2","contract":"BuildFlightBrokerPublicationV2",
        "role":"provisional","action_id":action,"source_generation":after,"authorized_transition_contract":transition_ref["contract"],
        "authorized_transition_digest":transition_ref["receipt_digest"],"lease_epoch":epoch,"owner_nonce":nonce,"result_path":result_path,
        "result_digest":fsio::sha256_label(&result_bytes),"snapshot_required":false,"snapshot_manifest_path":"","snapshot_manifest_digest":"",
        "terminal_path":owner.join("terminal.json"),"complete":false,"acceptance_eligible":false,"release_proof":false})
    {
        return Err(invalid("docgen_publication_binding_invalid"));
    }
    let (capsule_bytes, capsule) = cargo_capsule::validate(
        root,
        owner,
        flight,
        action,
        epoch,
        nonce,
        before,
        &terminal["wrapper_capsule_custody"],
        rule,
    )?;
    if result["docgen_cargo_tool_identity"] != capsule["tool_identity"] {
        return Err(invalid("docgen_cargo_identity_binding_invalid"));
    }
    let child_path = result["child_receipt"]["path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| invalid("docgen_child_path_missing"))?;
    let child_digest = result["child_receipt"]["digest"]
        .as_str()
        .ok_or_else(|| invalid("docgen_child_digest_missing"))?;
    if result["child_receipt"]["verified"] != true
        || !child_path.starts_with(root.join("out/run/build-singleflight"))
    {
        return Err(invalid("docgen_child_reference_invalid"));
    }
    let child_bytes = successful_child(&child_path, child_digest)?;
    let stage_path = flight.join("docgen-stage-publish.json");
    let (stage_bytes, stage) = cargo_capsule::read_record(&stage_path)?;
    let (pre_bytes, pre) = read_state(&flight.join("docgen-output-state-before.json"))?;
    let (post_bytes, post) = read_state(&flight.join("docgen-output-state-after.json"))?;
    let stage_ref = &result["docgen_stage_publish"];
    if *stage_ref
        != json!({"status":stage["status"],"path":stage_path,"digest":fsio::sha256_hex(&stage_bytes)})
        || stage["schema"] != "kagiroi.build_flight_broker.docgen_stage_publish.v1"
        || stage["rollback_complete"] != true
        || stage["rollback_attempted"] != false
        || stage["acceptance_eligible"] != false
        || stage["release_proof"] != false
        || stage["pre_state_digest"] != fsio::sha256_hex(&pre_bytes)
    {
        return Err(invalid("docgen_stage_reference_invalid"));
    }
    let total = OUTPUTS
        .iter()
        .map(|p| {
            pre["paths"][*p]["size"].as_u64().unwrap() + post["paths"][*p]["size"].as_u64().unwrap()
        })
        .sum::<u64>();
    if total > MAX_TOTAL as u64 {
        return Err(invalid("docgen_state_size_limit_exceeded"));
    }
    let mut changed: Vec<_> = OUTPUTS
        .iter()
        .filter(|p| pre["paths"][**p] != post["paths"][**p])
        .map(|p| p.to_string())
        .collect();
    changed.sort();
    let staged: Vec<_> = OUTPUTS
        .iter()
        .map(|p| {
            let mut v = post["paths"][*p].clone();
            v["path"] = json!(p);
            v
        })
        .collect();
    if stage["changed_paths"] != json!(changed)
        || stage["staged_outputs"] != json!(staged)
        || OUTPUTS
            .iter()
            .any(|p| pre["paths"][*p]["mode"] != post["paths"][*p]["mode"])
    {
        return Err(invalid("docgen_stage_delta_invalid"));
    }
    let mut components = vec![
        capsule_bytes,
        child_bytes,
        stage_bytes,
        pre_bytes,
        post_bytes,
    ];
    if stage["status"] == "unchanged" {
        if !keys(
            &stage,
            &[
                "schema",
                "status",
                "published",
                "outputs_clean_before",
                "changed_paths",
                "rollback_attempted",
                "rollback_complete",
                "acceptance_eligible",
                "release_proof",
                "pre_state_digest",
                "staged_outputs",
            ],
        ) || stage["published"] != false
            || !changed.is_empty()
            || before != after
            || *transition_ref != Evidence::default().transition
            || stage["outputs_clean_before"].as_bool().is_none()
        {
            return Err(invalid("docgen_unchanged_binding_invalid"));
        }
    } else if stage["status"] == "published" {
        if !keys(
            &stage,
            &[
                "schema",
                "status",
                "published",
                "outputs_clean_before",
                "changed_paths",
                "rollback_attempted",
                "rollback_complete",
                "acceptance_eligible",
                "release_proof",
                "pre_state_digest",
                "staged_outputs",
                "journal_path",
                "journal_digest",
            ],
        ) || stage["published"] != true
            || stage["outputs_clean_before"] != true
            || changed.is_empty()
            || transition_ref["accepted"] != true
            || transition_ref["contract"] != CONTRACT
            || transition_ref["receipt_path"]
                != flight
                    .join("docgen-source-transition.json")
                    .to_string_lossy()
                    .as_ref()
        {
            return Err(invalid("docgen_published_binding_invalid"));
        }
        let (transition_bytes, transition) =
            cargo_capsule::read_record(&flight.join("docgen-source-transition.json"))?;
        if transition_ref["receipt_digest"] != fsio::sha256_hex(&transition_bytes) {
            return Err(invalid("docgen_transition_digest_changed"));
        }
        let protected_now = protected(git, root)?;
        let core = json!({"normalized_action_digest":format!("sha256:{invocation}"),"source_before":format!("sha256:{before}"),
            "source_after":format!("sha256:{after}"),"protected_before":format!("sha256:{protected_now}"),"protected_after":format!("sha256:{protected_now}"),
            "outputs_clean_before":true,"allowed_paths":OUTPUTS,"changed_paths":changed,
            "outputs":OUTPUTS.iter().map(|p|json!({"path":p,"sha256":post["paths"][*p]["sha256"],"size":post["paths"][*p]["size"],"mode":post["paths"][*p]["mode"]})).collect::<Vec<_>>(),
            "child_receipt_digest":format!("sha256:{child_digest}"),"stage_publish_receipt_digest":format!("sha256:{}",stage_ref["digest"].as_str().unwrap()),
            "cargo_tool_identity_digest":capsule["tool_identity_digest"],"singleflight_identity_digest":format!("sha256:{singleflight}"),
            "finite_timeout_required":true,"deadline_exceeded":false,"process_group_survivor_detected":false});
        let mut expected = core.clone();
        for (key, value) in [
            (
                "schema",
                json!("kagiroi.build_flight_broker.docgen_source_transition.v1"),
            ),
            ("contract", json!(CONTRACT)),
            ("authorized", json!(true)),
            ("normalized_action", json!(COMMAND.join(" "))),
            (
                "transition_binding_digest",
                json!(fsio::sha256_label(fsio::canonical_json(&core).as_bytes())),
            ),
            (
                "child_receipt",
                json!({"path":child_path,"digest":format!("sha256:{child_digest}"),"verified":true}),
            ),
            (
                "stage_publish_receipt",
                json!({"path":stage_path,"digest":core["stage_publish_receipt_digest"],"verified":true}),
            ),
            ("source_continuity_accepted", json!(true)),
            ("acceptance_eligible", json!(false)),
            ("release_proof", json!(false)),
        ] {
            expected[key] = value;
        }
        if transition != expected {
            return Err(invalid("docgen_transition_core_binding_invalid"));
        }
        let journal_path = flight.join("docgen-transaction/journal.json");
        let (journal_bytes, journal) = cargo_capsule::read_record(&journal_path)?;
        let phase = match frontier {
            CommitFrontier::Pending => "outputs_published_pending_broker",
            CommitFrontier::Committed => "broker_committed",
        };
        if !keys(
            &journal,
            &[
                "schema",
                "phase",
                "repo_root",
                "broker_result_path",
                "broker_publication_path",
                "broker_owner_artifacts_root",
                "changed_paths",
                "replaced_paths",
                "pre",
                "post",
                "acceptance_eligible",
                "release_proof",
            ],
        ) || journal["schema"] != JOURNAL_SCHEMA
            || journal["phase"] != phase
            || journal["repo_root"] != root.to_string_lossy().as_ref()
            || journal["broker_result_path"] != result_path.to_string_lossy().as_ref()
            || journal["broker_publication_path"] != publication_path.to_string_lossy().as_ref()
            || journal["broker_owner_artifacts_root"]
                != owner.ancestors().nth(2).unwrap().to_string_lossy().as_ref()
            || journal["changed_paths"] != json!(changed)
            || journal["replaced_paths"] != json!(changed)
            || journal["acceptance_eligible"] != false
            || journal["release_proof"] != false
            || stage["journal_path"] != journal_path.to_string_lossy().as_ref()
            || !keys(
                &journal["pre"],
                &changed.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            || !keys(
                &journal["post"],
                &changed.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        {
            return Err(invalid("docgen_commit_journal_invalid"));
        }
        for relative in &changed {
            let backup = flight
                .join("docgen-transaction/preimages")
                .join(Path::new(relative).file_name().unwrap());
            let mut expected_pre = pre["paths"][relative].clone();
            expected_pre["backup_path"] = json!(backup);
            expected_pre["backup_sha256"] = pre["paths"][relative]["sha256"].clone();
            if journal["pre"][relative] != expected_pre
                || journal["post"][relative] != post["paths"][relative]
                || image(
                    &backup,
                    &flight.join("docgen-transaction/preimages"),
                    MAX_TOTAL,
                )?
                .state
                    != pre["paths"][relative]
            {
                return Err(invalid("docgen_commit_preimage_invalid"));
            }
        }
        let mut pending = journal.clone();
        pending["phase"] = json!("outputs_published_pending_broker");
        if stage["journal_digest"] != fsio::sha256_hex(&encoded(&pending)) {
            return Err(invalid("docgen_journal_publication_binding_invalid"));
        }
        components.extend([transition_bytes, journal_bytes]);
    } else {
        return Err(invalid("docgen_stage_not_completed"));
    }
    if !tracked_regular(git, root) {
        return Err(invalid("docgen_output_tracking_changed"));
    }
    if generation(git, root)? != after || states(&snapshot(root)?) != post {
        return Err(invalid("docgen_current_source_or_outputs_changed"));
    }
    Ok(Verified {
        evidence: Evidence {
            tool: result["docgen_cargo_tool_identity"].clone(),
            transition: transition_ref.clone(),
            stage: stage_ref.clone(),
        },
        components,
    })
}
