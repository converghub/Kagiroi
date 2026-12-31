//! Task-owned configuration and durable observations for broker admission.
//! The runner configures one existing ledger. Producer/cycle requests acquire
//! nothing here: only the broker owner may take their heavy root grant.
use super::{c, lane_step};
use crate::domain::{CommandReceipt, rejected};
use crate::runner::{Run, save};
use crate::{ArtifactRefV1, TaskError};
use admission::managed::{
    self, Completion, ExecutionClass, FeedbackKind, Owner, Phase, Terminal, Work,
};
use admission::{AdmissionError, TaskOwner, Verdict, Waiter, WaiterVerdict};
use kagiroi_broker::devcycle::snapshot;
use kagiroi_broker::{host_admission as bridge, protected_data as data};
use kagiroi_host_admission as admission;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI32, Ordering},
};
use std::time::Instant;

const SNAPSHOT_SCHEMA: &str = "kagiroi.task.broker_admission_observation.v1";
const MAX_RECORDS: usize = 256;
const MAX_TOTAL_BYTES: usize = 8 << 20;

fn blocked(reason: &str) -> AdmissionError {
    AdmissionError::Rejected(reason.into())
}

/// The original runner owns the Task lock and primary storage lease. These
/// fields are never reconstructed from candidate data or a receipt flag.
struct BootstrapHost {
    store: crate::FileTaskStore,
    lease: crate::reservation::Lease,
    owner: Owner,
    deadline: Instant,
    cancelled: Option<Arc<AtomicBool>>,
    verified_end: Option<(PathBuf, String)>,
}
impl admission::Host for BootstrapHost {
    fn memory_bytes(&self) -> Option<u64> {
        crate::host_ram::TaskHost.memory_bytes()
    }
    fn boot_session(&self) -> Option<String> {
        crate::host_ram::TaskHost.boot_session()
    }
    fn settle_task_owner(&self, owner: &TaskOwner) -> Verdict {
        crate::host_ram::TaskHost.settle_task_owner(owner)
    }
    fn probe_waiter_owner(&self, waiter: &Waiter) -> WaiterVerdict {
        crate::host_ram::TaskHost.probe_waiter_owner(waiter)
    }
}
impl managed::Host for BootstrapHost {
    fn verify_owner(&self, owner: &Owner) -> Result<(), AdmissionError> {
        if owner != &self.owner
            || owner.pid != std::process::id()
            || kagiroi_broker::hostproc::pid_identity(owner.pid as i32).as_ref()
                != Some(&owner.process_birth)
            || Instant::now() >= self.deadline
            || self
                .cancelled
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::SeqCst))
        {
            return Err(blocked("task_bootstrap_owner_inactive"));
        }
        crate::reservation::reference_owner(&self.store, &self.lease)
            .map_err(|_| blocked("task_bootstrap_storage_owner_changed"))?;
        let task = self
            .store
            .load(&self.lease.task_id)
            .map_err(|_| blocked("task_bootstrap_task_unreadable"))?;
        if task.cancel_requested || task.state.is_terminal() {
            return Err(blocked("task_bootstrap_task_cancelled"));
        }
        Ok(())
    }
    fn verify_parent(&self, _: &Owner, _: &Owner) -> Result<(), AdmissionError> {
        Err(blocked("task_bootstrap_child_grant_unsupported"))
    }
    fn verify_feedback(&self, _: &Owner, _: FeedbackKind) -> Result<(), AdmissionError> {
        Err(blocked("task_bootstrap_is_not_feedback"))
    }
    fn verify_terminal(&self, owner: &Owner, terminal: &Terminal) -> Result<(), AdmissionError> {
        let Some((path, digest)) = &self.verified_end else {
            return Err(blocked("task_bootstrap_wait_unverified"));
        };
        if owner != &self.owner
            || terminal.reference != path.to_string_lossy()
            || &terminal.bytes_digest != digest
            || terminal.observation_scope != "original_task_bootstrap_supervision"
        {
            return Err(blocked("task_bootstrap_terminal_mismatch"));
        }
        let blob = data::Blob::read(path, MAX_TOTAL_BYTES, Some(0o600))
            .map_err(|_| blocked("task_bootstrap_terminal_unreadable"))?;
        if blob.digest.trim_start_matches("sha256:") != digest || !blob.unchanged() {
            return Err(blocked("task_bootstrap_terminal_changed"));
        }
        Ok(())
    }
}

/// No circular bootstrap: the already trusted Task runtime links the common
/// arbiter and runs only the existing fixed installer. The standalone install
/// entry uses the same arbiter through kagiroi-admission-bootstrap.
pub(super) fn install_broker(run: &mut Run<'_>, lane: &Path) -> Result<CommandReceipt, TaskError> {
    let lease = run
        .storage
        .lease
        .clone()
        .ok_or_else(|| rejected("task_bootstrap_storage_lease_missing"))?;
    let loaded = kagiroi_broker::policy::load_from(lane)
        .map_err(|_| rejected("task_bootstrap_policy_unreadable"))?;
    let git = kagiroi_broker::gitio::Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    let source = kagiroi_broker::sourcegen::source_generation(&git, lane)
        .map_err(|_| rejected("task_bootstrap_source_unreadable"))?;
    let mut command = c::broker_install(lane)?;
    if let Some(bin) = &run.lane_cargo_bin {
        c::use_cargo_bin(&mut command, bin)?;
    }
    let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let config = run.storage.host_ram.clone();
    let bytes = config.xtask_producer_build_bytes;
    let jobs = admission::cargo_jobs::granted_jobs(bytes, parallelism)
        .map_err(|e| rejected(e.to_string()))?;
    command.env.retain(|(key, _)| key != "CARGO_BUILD_JOBS");
    command
        .env
        .push(("CARGO_BUILD_JOBS".into(), jobs.to_string()));
    let action = crate::sha256(
        &serde_json::to_vec(&json!({"argv":command.argv,"cwd":command.cwd,
        "source":source,"jobs":jobs,"phase":"broker_bootstrap"}))
        .map_err(|e| rejected(e.to_string()))?,
    );
    let owner = Owner {
        checkout: admission::path_text(lane)?,
        checkout_identity: admission::dir_identity(lane)?,
        action_digest: action,
        source_generation: source.trim_start_matches("sha256:").into(),
        epoch: lease.generation,
        nonce: kagiroi_broker::hostproc::random_hex(32)
            .ok_or_else(|| rejected("task_bootstrap_nonce_unavailable"))?,
        pid: std::process::id(),
        process_birth: kagiroi_broker::hostproc::pid_identity(std::process::id() as i32)
            .ok_or_else(|| rejected("task_bootstrap_birth_unavailable"))?,
        boot_session: admission::boot_session()
            .ok_or_else(|| rejected("task_bootstrap_boot_unavailable"))?,
        scope: format!("task/{}/broker-bootstrap", run.id),
        phase: Phase::BrokerBootstrap,
        execution_class: ExecutionClass::AuthorityFreeLocalDiagnostic,
    };
    let mut host = BootstrapHost {
        store: run.store.clone(),
        lease,
        owner: owner.clone(),
        deadline: run.deadline,
        cancelled: run.start_stop.clone(),
        verified_end: None,
    };
    let supervised = crate::cargo_domain::tree_supervised_command(
        command.argv,
        &command.cwd,
        command.env,
        &run.dir.join("lane-broker.supervisor.json"),
        run.deadline,
        c::granted_lane_limits(&[], bytes),
    )?;
    let acquired = crate::runner::recorded_step(run, "lane-broker-admission", || {
        match managed::acquire_root(
            &config,
            &managed::RootRequest {
                owner: owner.clone(),
                bytes,
                resident_bytes: bytes,
                work: Work::Heavy,
            },
            run.deadline,
            &host,
        ) {
            Ok((records, grant)) => {
                let value = json!({"schema":SNAPSHOT_SCHEMA,"owner":owner,"grant":grant.reference(),"attempts":records,
                    "child_started":false,"child_reaped":true,"acceptance_eligible":false,"release_proof":false});
                let saved = serde_json::to_vec(&value)
                    .map_err(|e| rejected(e.to_string()))
                    .and_then(|bytes| save(&run.dir, "lane-broker.admission.json", &bytes));
                match saved {
                    Ok(artifact) => (
                        json!({"artifacts":[artifact],"child_started":false,"child_reaped":true}),
                        Ok(grant),
                    ),
                    Err(error) => {
                        let settlement = managed::finish(&grant, Completion::NotStarted, &host);
                        (
                            json!({"child_started":false,"child_reaped":true,"settlement":settlement.ok(),"error":error.code()}),
                            Err(error),
                        )
                    }
                }
            }
            Err(failure) => {
                let value = json!({"schema":SNAPSHOT_SCHEMA,"owner":owner,"attempts":failure.records,
                    "child_started":false,"child_reaped":true,"error":failure.error.to_string(),"acceptance_eligible":false,"release_proof":false});
                (value, Err(failure.error.into()))
            }
        }
    })?;
    let observed = kagiroi_broker::sourcegen::source_generation(&git, lane)
        .map_err(|_| rejected("task_bootstrap_source_unreadable"));
    if observed.as_ref().ok() != Some(&source) {
        managed::finish(&acquired, Completion::NotStarted, &host)?;
        return Err(rejected("task_bootstrap_source_changed"));
    }
    let mut observed_output = 0;
    let mut unknown = false;
    let result = crate::runner::recorded_step(run, "lane-broker", || {
        if let Err(error) = run.check_active() {
            let settlement = managed::finish(&acquired, Completion::NotStarted, &host);
            return (
                json!({"child_started":false,"child_reaped":true,"error":error.code(),"settlement":settlement.ok()}),
                Err(error),
            );
        }
        let mut started = false;
        let mut launch = |_: &std::process::Command| -> Result<(), TaskError> {
            managed::begin(&acquired, &host)?;
            started = true;
            Ok(())
        };
        let executed = crate::domain::execute_with_start(
            supervised,
            run.deadline,
            run.output_remaining,
            || run.cancelled(),
            crate::cargo_domain::TREE_DOMAIN,
            &mut launch,
        );
        let receipt = match executed {
            Ok(receipt) => receipt,
            Err(error) => {
                unknown = true;
                let completion = if started {
                    Completion::Unknown("task_bootstrap_execution_unknown".into())
                } else {
                    Completion::NotStarted
                };
                let settlement = managed::finish(&acquired, completion, &host);
                return (
                    json!({"child_started":true,"child_reaped":false,"error":error.code(),"settlement":settlement.ok()}),
                    Err(error),
                );
            }
        };
        observed_output = receipt.output_bytes_observed;
        unknown = !receipt.child_reaped;
        let collect = (|| -> Result<(Value, Vec<ArtifactRefV1>), TaskError> {
            if receipt.child_started
                && receipt.child_reaped
                && receipt.supervisor_wait.as_ref().is_none_or(|wait| {
                    wait.owner_pid() != std::process::id() || !wait.status().success()
                })
            {
                return Err(rejected("task_bootstrap_original_wait_missing"));
            }
            let value = serde_json::to_value(&receipt).map_err(|e| rejected(e.to_string()))?;
            let raw = serde_json::to_vec(&value).map_err(|e| rejected(e.to_string()))?;
            let original = save(&run.dir, "lane-broker.admission-supervision.json", &raw)?;
            let terminal = if !receipt.child_started && !started {
                Completion::NotStarted
            } else if receipt.child_reaped {
                // `receipt` came from the actual domain execution above. A
                // public JSON flag cannot construct this private proof field.
                host.verified_end = Some((run.dir.join(&original.name), original.sha256.clone()));
                Completion::Ended(Terminal {
                    reference: run.dir.join(&original.name).to_string_lossy().into_owned(),
                    bytes_digest: original.sha256.clone(),
                    observation_scope: "original_task_bootstrap_supervision".into(),
                })
            } else {
                Completion::Unknown("task_bootstrap_cleanup_unknown".into())
            };
            let settled = managed::finish(&acquired, terminal, &host)?;
            let settlement = save(
                &run.dir,
                "lane-broker.admission-settlement.json",
                &serde_json::to_vec(&settled).map_err(|e| rejected(e.to_string()))?,
            )?;
            let out = save(&run.dir, "lane-broker.stdout", &receipt.stdout)?;
            let err = save(&run.dir, "lane-broker.stderr", &receipt.stderr)?;
            Ok((value, vec![original, settlement, out, err]))
        })();
        match collect {
            Err(error) => (
                json!({"child_started":receipt.child_started,"child_reaped":receipt.child_reaped,
                "error":error.code(),"original_retained":true}),
                Err(error),
            ),
            Ok((mut value, artifacts)) => {
                value["artifacts"] = json!(artifacts);
                let result = if !receipt.child_reaped {
                    Err(rejected("supervisor_cleanup_unknown"))
                } else if run.cancelled() {
                    Err(rejected("task_cancel_requested"))
                } else if receipt.outcome != "exited" {
                    Err(rejected(receipt.outcome.clone()))
                } else {
                    Ok(receipt)
                };
                (value, result)
            }
        }
    });
    run.output_remaining = run.output_remaining.saturating_sub(observed_output);
    if unknown {
        run.record_event(crate::TaskEventV1::TaskQuarantined {
            reason: "supervisor_cleanup_unknown".into(),
        })?;
    }
    result
}

pub(super) fn configure(run: &Run<'_>, lane: &Path) -> Result<(), TaskError> {
    let config = &run.storage.host_ram;
    config.validate()?;
    let dir = config.dir()?;
    let shared = admission::default_dir()?;
    let owner = crate::reservation::reference_owner(
        run.store,
        run.storage
            .lease
            .as_ref()
            .ok_or_else(|| rejected("task_storage_parent_missing"))?,
    )?;
    let consumer = crate::dependency_references::ConsumerLane::observe(lane)?.binding();
    if consumer["task_id"] != owner.task_id {
        return Err(rejected("task_storage_consumer_mismatch"));
    }
    let (store_device, store_inode) = admission::dir_identity(run.store.root())?;
    let (lane_device, lane_inode) = admission::dir_identity(lane)?;
    let storage_parent = bridge::TaskStorageContext {
        store_root: run.store.root().into(),
        store_device,
        store_inode,
        task_id: owner.task_id,
        reservation_generation: owner.generation,
        owner_nonce: owner.owner_nonce,
        ledger_revision: owner.ledger_revision,
        lane_path: lane.into(),
        lane_device,
        lane_inode,
        lane_lease_generation: consumer["lease_generation"]
            .as_u64()
            .ok_or_else(|| rejected("task_storage_lease_generation_missing"))?,
        lane_lease_sha256: consumer["lease_sha256"]
            .as_str()
            .ok_or_else(|| rejected("task_storage_lease_digest_missing"))?
            .into(),
    };
    let value = bridge::CheckoutConfig {
        schema: bridge::CONFIG_SCHEMA.into(),
        mode: if dir == shared {
            "shared"
        } else {
            "isolated_fixture"
        }
        .into(),
        ledger_dir: dir,
        policy: config.policy(),
        admission_wait_ms: config.admission_wait_ms,
        // Bounded engineering estimate for each delegating worker. This is
        // inside the already configured root, never added to the host budget.
        delegating_resident_bytes: 256 << 20,
        storage_parent: Some(storage_parent),
        acceptance_eligible: false,
        release_proof: false,
    };
    let parent = lane.join(".git/kagiroi");
    data::Directory::private(&parent).map_err(|e| rejected(e.to_string()))?;
    let path = lane.join(bridge::CONFIG_PATH);
    if fs::symlink_metadata(&path).is_ok() {
        return Err(rejected("task_admission_config_already_exists"));
    }
    data::write_json(
        &path,
        &serde_json::to_value(value).map_err(|e| rejected(e.to_string()))?,
    )
    .map_err(|e| rejected(e.to_string()))
}

/// The standard entry's exact policy-enabled query must confirm the installed
/// implementation. A missing/old/invalid contract is a stop, never old outer
/// reservation fallback on this managed route.
pub(super) fn check_entry(run: &mut Run<'_>, lane: &Path) -> Result<(), TaskError> {
    let receipt = lane_step(
        run,
        "lane-admission-contract",
        c::broker_query(lane, &["--print-host-admission-contract".into()])?,
        &[],
    )?;
    let value: Value = serde_json::from_slice(&receipt.stdout)
        .map_err(|_| rejected("task_admission_contract_unreadable"))?;
    if receipt.exit_code != Some(0) || value != bridge::entry_contract() {
        return Err(rejected("task_admission_contract_mismatch"));
    }
    Ok(())
}

fn scan(
    root: &Path,
    dir: &Path,
    depth: usize,
    paths: &mut Vec<PathBuf>,
    nodes: &mut Option<usize>,
) -> Result<(), TaskError> {
    if depth > 4 || paths.len() > MAX_RECORDS {
        return Err(rejected("task_admission_record_budget"));
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut visited = 0;
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(rejected("task_admission_record_symlink"));
        }
        // A successful live cycle also journals every snapshot node in
        // <flight>/<epoch.nonce>. Count those regular files separately,
        // bounded across the entire traversal. Never skip a directory,
        // a link, or anything in the host-admission- namespace.
        if depth == 2
            && kind.is_file()
            && let Some(left) = nodes.as_mut()
            && entry
                .file_name()
                .to_str()
                .is_some_and(snapshot::is_preparation_node_name)
        {
            *left = left
                .checked_sub(1)
                .ok_or_else(|| rejected("task_admission_snapshot_node_budget"))?;
            continue;
        }
        visited += 1;
        if visited > 512 {
            return Err(rejected("task_admission_directory_budget"));
        }
        if kind.is_dir() {
            scan(root, &entry.path(), depth + 1, paths, nodes)?;
        } else if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("host-admission-") && name.ends_with(".json"))
        {
            paths.push(
                entry
                    .path()
                    .strip_prefix(root)
                    .map_err(|_| rejected("task_admission_path_escape"))?
                    .to_path_buf(),
            );
        }
    }
    Ok(())
}

fn capture(
    task_dir: &Path,
    lane: &Path,
    step: &str,
    receipt: &CommandReceipt,
) -> Result<(ArtifactRefV1, Value), TaskError> {
    let mut paths = Vec::new();
    scan(
        lane,
        &lane.join("out/run/build-broker/owner-artifacts-v2"),
        0,
        &mut paths,
        &mut (step == "cycle").then_some(snapshot::MAX_PREPARATION_NODES),
    )?;
    paths.sort();
    if paths.len() > MAX_RECORDS {
        return Err(rejected("task_admission_record_budget"));
    }
    let mut entries = Vec::new();
    let mut total = 0usize;
    let mut roots = 0usize;
    for relative in paths {
        let blob = data::Blob::read(&lane.join(&relative), MAX_TOTAL_BYTES, Some(0o600))
            .map_err(|e| rejected(format!("task_admission_record_unreadable:{e}")))?;
        total = total
            .checked_add(blob.bytes.len())
            .ok_or_else(|| rejected("task_admission_record_budget"))?;
        if total > MAX_TOTAL_BYTES {
            return Err(rejected("task_admission_record_budget"));
        }
        if relative.file_name().and_then(|s| s.to_str()) == Some("host-admission-root.v1.json") {
            roots += 1;
        }
        // Preserve the exact original bytes/digest, owner and generation.
        // This capture never asserts that an unknown child has terminated.
        let bytes = String::from_utf8(blob.bytes.clone())
            .map_err(|_| rejected("task_admission_record_not_utf8"))?;
        if !blob.unchanged() {
            return Err(rejected("task_admission_record_changed"));
        }
        entries.push(
            json!({"original_path":lane.join(relative),"sha256":blob.digest,"bytes_utf8":bytes}),
        );
    }
    let value = json!({"schema":SNAPSHOT_SCHEMA,"lane":lane,"step":step,
        "outer_child_reaped":receipt.child_reaped,"outer_outcome":receipt.outcome,
        "records":entries,"capture_scope":"original immutable owner records observed after this step",
        "record_set_complete":receipt.child_reaped,"acceptance_eligible":false,"release_proof":false});
    let bytes = serde_json::to_vec(&value).map_err(|e| rejected(e.to_string()))?;
    let artifact = save(task_dir, &format!("{step}.broker-admission.json"), &bytes)?;
    Ok((
        artifact.clone(),
        json!({"schema":SNAPSHOT_SCHEMA,"owner_phase_admission":true,
        "outer_root_reservations":0,"observed_root_records_cumulative":roots,
        "artifact":artifact,"acceptance_eligible":false,"release_proof":false}),
    ))
}

pub(super) fn broker_step(
    run: &mut Run<'_>,
    step: &str,
    lane: &Path,
    mut command: c::LaneCommand,
) -> (Value, Result<CommandReceipt, TaskError>) {
    let dir = run.dir.clone();
    let mut observation = json!({"owner_phase_admission":true,"outer_root_reservations":0,
        "capture":"unavailable; retain the original lane","acceptance_eligible":false,"release_proof":false});
    let prepared = (|| {
        if let Some(bin) = &run.lane_cargo_bin {
            c::use_cargo_bin(&mut command, bin)?;
        }
        let receipt = run.dir.join(format!("{step}.supervisor.json"));
        if cfg!(all(target_os = "macos", target_arch = "aarch64"))
            && step == "cycle"
            && super::outside_isolation(run)
        {
            return crate::cargo_domain::owner_boot_command(command, &receipt, run.deadline);
        }
        crate::cargo_domain::tree_supervised_command(
            command.argv,
            &command.cwd,
            command.env,
            &receipt,
            run.deadline,
            c::lane_limits(&[]),
        )
    })();
    let result = prepared.and_then(|command| {
        run.step_with_unknown_observation(
            step,
            command,
            crate::cargo_domain::TREE_DOMAIN,
            |receipt| {
                let (artifact, record) = capture(&dir, lane, step, receipt)?;
                observation = record;
                Ok(vec![artifact])
            },
        )
    });
    (observation, result)
}

/// How the lane gets its standard entry (#195).
pub(super) enum EntrySource {
    /// A verified BrokerEntry origin was placed (no compile).
    Placed(Value),
    /// The lane installs. With a claim (#195 R1), it is the one install of
    /// the install join's key: the caller records its end with
    /// [`finish_entry_install`] whatever happens, so that its waiters place
    /// its publication or one of them installs instead.
    Install(Option<(PathBuf, kagiroi_broker::prebuilt::prejoin::Claim)>),
}

/// #195 A (BrokerEntryPlacementV1): the lane's standard entry from a
/// verified BrokerEntry origin of the lanes root's store, placed by this
/// trusted runtime before any candidate exists in the lane. A miss installs
/// as before. A matching origin that refuses is an error, never a silent
/// reinstall over a broken origin.
///
/// #195 R1 (install join): on a miss, lanes that start at the same time join
/// on the install join's in-flight marker of the store
/// ([`kagiroi_broker::prebuilt::broker_entry::join_install`]): the first
/// claims and installs; the others wait here, before the install's host RAM
/// reservation and holding none, and place the claimant's publication once
/// [`broker_entry::find`] and [`broker_entry::place`] verify it. The wait
/// ends at this Task's deadline less the margin or the claimant's deadline
/// plus its grace, whichever is first; it then stops the Task (typed),
/// without installing. It returns to an install only when the claimant
/// recorded a failure (`takeover`, with its reason) or its publication is
/// not this lane's (`exact_miss_after_publication`).
pub(super) fn place_broker_entry(
    run: &mut Run<'_>,
    lane: &Path,
    store: &Path,
) -> Result<EntrySource, TaskError> {
    use kagiroi_broker::prebuilt::{broker_entry, origin::LocalOwner, prejoin};
    let loaded = kagiroi_broker::policy::load_from(lane)
        .map_err(|_| rejected("task_bootstrap_policy_unreadable"))?;
    let git = kagiroi_broker::gitio::Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    // The environment the lane's installer would get (the same configured
    // account cargo bin as `install_broker`).
    let mut install = c::broker_install(lane)?;
    if let Some(bin) = &run.lane_cargo_bin {
        c::use_cargo_bin(&mut install, bin)?;
    }
    let env: kagiroi_broker::envscan::Env = install
        .env
        .into_iter()
        .map(|(key, value)| (key.into_bytes(), value.into_bytes()))
        .collect();
    let epoch = run
        .storage
        .lease
        .as_ref()
        .map(|lease| lease.generation)
        .ok_or_else(|| rejected("task_bootstrap_storage_lease_missing"))?;
    let deadline_epoch_ms = kagiroi_broker::hostproc::epoch_ms().saturating_add(
        run.deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64,
    );
    let runner: &Run<'_> = run;
    crate::runner::recorded_step(runner, "lane-broker-placement", || {
        let mut join_record = Value::Null;
        let result = (|| -> Result<EntrySource, TaskError> {
            let interrupt = AtomicI32::new(0);
            let (toolchain, text) = broker_entry::observe_consumer(lane, &env, &interrupt)
                .map_err(|e| {
                    rejected(format!("lane_broker_placement_unobservable:{}", e.reason()))
                })?;
            let nonce = || {
                kagiroi_broker::hostproc::random_hex(32)
                    .ok_or_else(|| rejected("task_bootstrap_nonce_unavailable"))
            };
            let place = |key: &kagiroi_broker::prebuilt::origin::OriginKeyV2| {
                let owner = LocalOwner {
                    lease_epoch: epoch,
                    owner_nonce: nonce()?,
                };
                let placed = broker_entry::place(&broker_entry::Request {
                    store_root: store,
                    key,
                    consumer_root: lane,
                    owner: &owner,
                    env: &env,
                    git: &git,
                    toolchain: &toolchain,
                    toolchain_text: &text,
                })
                .map_err(|e| rejected(format!("lane_broker_placement_refused:{}", e.reason())))?;
                Ok::<_, TaskError>(EntrySource::Placed(json!({"key": key.as_str(),
                    "record": placed.record, "record_digest": placed.record_digest,
                    "pin": placed.pin_path})))
            };
            let mut find = || broker_entry::find(store, lane, &toolchain, &env, &git);
            if let Some(key) = find()
                .map_err(|e| rejected(format!("lane_broker_placement_refused:{}", e.reason())))?
            {
                return place(&key);
            }
            let prekey = broker_entry::install_prekey(lane, &toolchain, &text, &env, &git)
                .map_err(|e| {
                    rejected(format!("lane_broker_install_join_unkeyed:{}", e.reason()))
                })?;
            let owner = prejoin::Owner::current(epoch, &nonce()?, lane)
                .map_err(|reason| rejected(format!("lane_broker_install_join_owner:{reason}")))?;
            let claimant = prejoin::Claimant {
                owner,
                reserving: false,
                deadline_epoch_ms: Some(deadline_epoch_ms),
            };
            let joined = broker_entry::join_install(
                store,
                &prekey,
                &claimant,
                &prejoin::Wait::for_flight(Some(deadline_epoch_ms)),
                &mut find,
                &|| runner.cancelled(),
            );
            join_record = joined.record().clone();
            match joined {
                prejoin::Joined::Build { claim, .. } => {
                    Ok(EntrySource::Install(Some((store.to_path_buf(), claim))))
                }
                prejoin::Joined::Solo { .. } => Ok(EntrySource::Install(None)),
                prejoin::Joined::Decided {
                    decided: Ok(key), ..
                } => place(&key),
                prejoin::Joined::Decided {
                    decided: Err(reason),
                    ..
                } => Err(rejected(format!("lane_broker_placement_refused:{reason}"))),
                prejoin::Joined::Stop { reason, .. } => Err(rejected(format!(
                    "lane_broker_install_join_stopped:{reason}"
                ))),
            }
        })();
        match result {
            Ok(source) => {
                let (outcome, placement) = match &source {
                    EntrySource::Placed(value) => ("placed", value.clone()),
                    EntrySource::Install(_) => ("miss", Value::Null),
                };
                (
                    json!({"outcome": outcome, "placement": placement, "install_join": join_record,
                        "child_started": false, "child_reaped": true,
                        "acceptance_eligible": false, "release_proof": false}),
                    Ok(source),
                )
            }
            Err(error) => (
                json!({"outcome": "stopped", "reason": error.to_string(), "install_join": join_record,
                    "child_started": false, "child_reaped": true}),
                Err(error),
            ),
        }
    })
}

/// #195 R1: records the end of this lane's install-join claim. `published`
/// only when its BrokerEntry producer flight exited 0 in the opted-in lane;
/// any other end releases one waiter to install itself, with `reason`.
///
/// The end is written before the step is recorded: a cancelled Task takes no
/// new step (the log refuses it), but its claim still ends, so a waiting lane
/// installs instead of waiting for this Task's deadline. The step records the
/// end whenever the Task can still take one.
pub(super) fn finish_entry_install(
    run: &Run<'_>,
    store: &Path,
    claim: &kagiroi_broker::prebuilt::prejoin::Claim,
    published: bool,
    reason: &str,
) -> Result<(), TaskError> {
    let result =
        kagiroi_broker::prebuilt::broker_entry::finish_install(store, claim, published, reason);
    let ended = result.is_ok();
    let recorded =
        crate::runner::recorded_step(run, "lane-broker-install-join-end", || match result {
            Ok(written) => (
                json!({"published": published, "reason": reason, "written": written,
                    "generation": claim.generation, "child_started": false, "child_reaped": true,
                    "acceptance_eligible": false, "release_proof": false}),
                Ok(()),
            ),
            Err(error) => {
                let error = rejected(format!(
                    "lane_broker_install_join_end_unrecorded:{}",
                    error.reason()
                ));
                (
                    json!({"published": published, "reason": reason, "error": error.to_string(),
                        "child_started": false, "child_reaped": true}),
                    Err(error),
                )
            }
        });
    match recorded {
        Err(_) if ended && run.cancelled() => Ok(()),
        recorded => recorded,
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_live_journal_has_its_own_bound_without_hiding_any_admission_record() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let owner = root.join("flight/owner");
        fs::create_dir_all(&owner).unwrap();
        let record = owner.join("host-admission-root.v1.json");
        fs::write(&record, []).unwrap();
        // A measured DisplayOS boot published 546 of these beside its records.
        for id in 0..546 {
            fs::write(
                owner.join(format!("snapshot-preparation-node-{id:064x}.json")),
                [],
            )
            .unwrap();
        }
        let read = |mut budget| {
            let mut paths = Vec::new();
            scan(root, root, 0, &mut paths, &mut budget)?;
            Ok::<_, TaskError>((paths, budget))
        };
        assert_eq!(
            read(Some(546)).unwrap(),
            (
                vec![PathBuf::from("flight/owner/host-admission-root.v1.json")],
                Some(0)
            )
        );
        let rejects = |budget, reason| {
            assert!(matches!(read(budget), Err(TaskError::Rejected(r)) if r==reason))
        };
        rejects(None, "task_admission_directory_budget");
        rejects(Some(545), "task_admission_snapshot_node_budget");
        for id in 0..511 {
            fs::write(owner.join(format!("unrelated-{id}")), []).unwrap();
        }
        assert!(read(Some(546)).is_ok());
        fs::write(
            owner.join("snapshot-preparation-node-NOT_A_DIGEST.json"),
            [],
        )
        .unwrap();
        rejects(Some(546), "task_admission_directory_budget");
    }

    #[test]
    fn a_journal_name_never_hides_a_link_or_a_subdirectory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let owner = root.join("flight/owner");
        let nested = owner.join(format!("snapshot-preparation-node-{:064x}.json", 0));
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("host-admission-start.v1.json"), []).unwrap();
        let mut paths = Vec::new();
        scan(root, root, 0, &mut paths, &mut Some(0)).unwrap();
        assert_eq!(paths.len(), 1);
        symlink(
            &nested,
            owner.join(format!("snapshot-preparation-node-{:064x}.json", 1)),
        )
        .unwrap();
        assert!(
            matches!(scan(root,root,0,&mut Vec::new(),&mut Some(1)),Err(TaskError::Rejected(r)) if r=="task_admission_record_symlink")
        );
    }
}
