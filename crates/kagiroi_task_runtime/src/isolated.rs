//! Isolated candidate gate execution for a DevelopmentCycleV1 whose working
//! tree holds a candidate applied as data (`xtask dev
//! --isolated-candidate-execution seatbelt-cargo`, run by the checkout's
//! sealed base-built xtask).
//!
//! A gate that executes candidate code is a direct `cargo test|check`. It
//! runs on a private copy of the checkout's index tree — no `.git`, broker,
//! lease, verifier or evidence — in the Rust/Cargo Seatbelt domain, with the
//! toolchain the tree pins and the read-only shared dependency area of its
//! Cargo.lock (built once from the host registry cache, checksums checked, no
//! network, and shared with the Task's agent and verification and with other
//! lanes of the same package set; #195). The lane only opens an area that is
//! already published: it holds no storage reservation, so it builds none and
//! refuses a lockfile whose area is not published
//! (`dependency_area_build_unreserved`) before anything is written there.
//! Once the cycle's gates have run, the lane removes its own directory (the
//! copy, its target, cargo home and temporary directory) and records what it
//! removed in its record ([`GateLane::remove_copy`], #195): the lane does not
//! carry it to the Task lane's retirement. The gates' verdicts do not depend
//! on it.
//! Any other gate is not isolatable and is reported as such; nothing here
//! falls back to host execution. After each run the copy must still hold the
//! same tree (tracked files unchanged, nothing unignored added), checked
//! through a private repository the gate cannot reach.
//!
//! Host diagnostic only: no containment, acceptance or release claim.
use crate::TaskError;
use crate::cargo_domain::{self, CargoSandbox};
use crate::domain::{self, regular, rejected};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// `candidate_execution` of a gate run in this lane.
pub const SEATBELT_RUST_CARGO: &str = "seatbelt_rust_cargo";
/// The execution domain of an isolated gate.
pub const EXECUTION_DOMAIN: &str = cargo_domain::CARGO_DOMAIN;

pub use autogenesis_core::gate_executor::cargo_gate_args;

/// One isolated run of a gate.
#[derive(Debug)]
pub struct GateRun {
    pub exit_code: Option<i32>,
    /// `exited`, `timed_out`, `output_budget_exceeded`, ...
    pub outcome: String,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The supervisor reaped its child and confirmed no survivors in its sampled
    /// process-group/descendant observation scope, not OS-backed containment.
    pub child_reaped: bool,
    /// The gate exited while descendants of it were still running; the
    /// supervisor stopped them afterwards. Reaping them does not make the gate
    /// acceptable: a gate must leave nothing behind when it exits.
    pub descendants_survived_exit: bool,
    /// The copy still holds the prepared tree and the dependency area is
    /// unchanged.
    pub tree_kept: bool,
    pub elapsed_ms: u64,
    /// The largest tree resident size the supervisor observed (sampled).
    pub peak_observed_tree_resident_bytes: Option<u64>,
}

/// Fresh execution and reused evidence remain different result types.
pub enum GateRunResult {
    Fresh(GateRun),
    Reused(crate::verification_reuse::VerifiedPowerReuse),
}

/// The same prepared gate supplies the seed key and the actual execution.
struct PreparedGate {
    command: std::process::Command,
    test_runner: Option<cargo_domain::InputTestRunner>,
}

/// The private copy, dependency area and sandbox of one cycle.
pub struct GateLane {
    /// Checked source of the trusted installed broker, distinct from the gitless candidate.
    checkout: PathBuf,
    /// Immutable trees of the base and the copy, captured before any gate runs.
    base_tree: String,
    candidate_tree: String,
    root: PathBuf,
    /// The device and inode of `root` when the lane made it: only that
    /// directory is removed by [`GateLane::remove_copy`].
    root_identity: (u64, u64),
    /// Gate runs whose child's end was not confirmed (reaped): while any is,
    /// the lane's directory is not removed.
    ends_unconfirmed: u32,
    /// #239 P4: a gate target seed claim of this lane's producer that the
    /// lane could not end; the lane's directory (its producer's original
    /// supervisor receipt with it) is then kept for the Task runtime to
    /// close the claim from.
    seed_claim_held: bool,
    copy: PathBuf,
    git_dir: PathBuf,
    index: PathBuf,
    sandbox: CargoSandbox,
    /// The shared dependency area's directory source (read-only).
    vendor: PathBuf,
    vendor_digest: String,
    runs: u32,
    /// Host RAM granted to the lane's gates; none means the generic budget.
    ram_grant: Option<cargo_domain::RamGrant>,
    /// Why the lane's gates have (or have not) a grant, when it came from a
    /// verified host ledger entry (`crate::host_ram::verify_stage_grant`).
    ram_grant_check: Option<Value>,
    managed_parent: Option<kagiroi_broker::host_admission::ParentCapability>,
    storage_parent: Option<StorageBorrow>,
    /// #239 P4: the gate target seed of the lane's opted-in gate, when the
    /// lane carries an opt-in ([`GateLane::enable_target_seed`]).
    seed: SeedState,
    /// What was prepared: tree, toolchain, dependencies.
    pub record: Value,
}

/// Whether and how the lane's opted-in gate gets a target seed.
enum SeedState {
    /// No opt-in: nothing changes.
    Off,
    /// The opt-in's gate gets this outcome without a seed (`absent:` or
    /// `blocked:` with the reason).
    Decided {
        gate_args: Vec<String>,
        outcome: String,
    },
    On(Box<crate::gate_seed::SeedLane>),
}

struct StorageBorrow {
    store: crate::FileTaskStore,
    parent: crate::reservation::ReferenceOwnerV1,
    consumer: crate::dependency_references::ConsumerLane,
    binding: kagiroi_broker::host_admission::TaskStorageContext,
    area: PathBuf,
    key: String,
    identity: (u64, u64),
}
impl StorageBorrow {
    fn check(&self) -> Result<(), TaskError> {
        let observed =
            crate::dependency_references::ConsumerLane::observe(&self.binding.lane_path)?;
        if observed != self.consumer {
            return Err(rejected("isolated_storage_consumer_changed"));
        }
        crate::reservation::borrow_reference(
            &self.store,
            &self.parent,
            &self.area,
            &self.key,
            self.identity,
            &self.binding.task_id,
            &self.binding.lane_path,
            (self.binding.lane_device, self.binding.lane_inode),
        )?;
        Ok(())
    }
}

fn git(cwd: &Path, args: &[&str], envs: &[(&str, &Path)]) -> Result<Vec<u8>, TaskError> {
    let mut command = domain::git_command(cwd, args);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command
        .output()
        .map_err(|_| rejected("isolated_git_unavailable"))?;
    if !output.status.success() {
        return Err(rejected(format!(
            "isolated_git_failed:{}",
            args.first().copied().unwrap_or("git")
        )));
    }
    Ok(output.stdout)
}

/// Clones the files of `tree` (as the private repository at `git_dir` lists
/// it) from the checkout into the empty `copy`. Nothing is cloned when the
/// tree holds an entry the runtime's tree policy does not admit for a clone
/// (a symlink or submodule; git then writes the whole copy).
fn clone_tree(
    checkout: &Path,
    copy: &Path,
    git_dir: &str,
    tree: &str,
) -> crate::tree_clone::Cloned {
    let listing = match git(
        copy,
        &[
            "--git-dir",
            git_dir,
            "ls-tree",
            "-r",
            "-z",
            "--format=%(objectmode) %(objectsize) %(path)",
            "--full-tree",
            tree,
        ],
        &[],
    ) {
        Ok(listing) => listing,
        Err(_) => return crate::tree_clone::Cloned::not_requested("tree_listing_failed"),
    };
    match crate::runner::admit_source_listing(&listing) {
        Ok(leaves) => crate::tree_clone::clone_listed(
            checkout,
            copy,
            leaves
                .names
                .iter()
                .map(|name| (name.as_str(), leaves.executable.contains(name))),
        ),
        Err(TaskError::Rejected(reason)) => {
            crate::tree_clone::Cloned::not_requested(&format!("tree_not_cloneable:{reason}"))
        }
        Err(other) => crate::tree_clone::Cloned::not_requested(&format!(
            "tree_not_cloneable:{}",
            other.code()
        )),
    }
}

fn text(path: &Path) -> Result<&str, TaskError> {
    path.to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| rejected("isolated_path_not_representable"))
}

/// The shared dependency areas root under the host home: the Task runtime
/// prepares its Tasks' areas there and a cycle's isolated lane uses the same
/// root.
pub fn dependency_areas(home: &Path) -> PathBuf {
    crate::deps::shared_root(home)
}

fn private_dir(path: &Path) -> Result<PathBuf, TaskError> {
    fs::create_dir(path).map_err(|e| rejected(format!("isolated_dir_unavailable:{e}")))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(fs::canonicalize(path)?)
}

impl GateLane {
    /// Prepares the lane for `checkout` in `root` (a new directory). The
    /// checkout's working tree must equal its index, with nothing unignored
    /// untracked: the index tree is then exactly what its source generation
    /// describes. `dependency_areas` holds the shared dependency areas
    /// ([`dependency_areas`]), where the Task runtime published the area of
    /// the tree's Cargo.lock.
    pub fn prepare(
        checkout: &Path,
        root: &Path,
        dependency_areas: &Path,
    ) -> Result<GateLane, TaskError> {
        // The broker's host admission handoff descriptor, which a configured
        // checkout's broker leaves open in its whole command tree.
        let inherited_fd = unsafe { libc::fcntl(201, libc::F_GETFD) } >= 0;
        Self::prepare_observed(checkout, root, dependency_areas, inherited_fd)
    }

    /// [`GateLane::prepare`] with the process's FD 201 observation given.
    /// The lane is managed when the checkout is configured for host
    /// admission or FD 201 is inherited: its root must then be a directory
    /// inside the checkout, the scope the parent capability and the Task
    /// storage reference are bound to, and it adopts the inherited parent.
    fn prepare_observed(
        checkout: &Path,
        root: &Path,
        dependency_areas: &Path,
        has_fd: bool,
    ) -> Result<GateLane, TaskError> {
        let checkout_path = fs::canonicalize(checkout)?;
        let checkout = checkout_path.as_path();
        let configured =
            fs::symlink_metadata(checkout.join(kagiroi_broker::host_admission::CONFIG_PATH))
                .is_ok();
        let managed_parent = if configured || has_fd {
            if !root.starts_with(checkout) || root == checkout {
                return Err(rejected("isolated_managed_root_outside_checkout"));
            }
            Some(
                kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(checkout)
                    .map_err(|e| rejected(format!("isolated_parent_capability_invalid:{e}")))?,
            )
        } else {
            None
        };
        let storage_context = managed_parent
            .as_ref()
            .and_then(|p| p.storage_parent())
            .cloned();
        let storage_parts = match &storage_context {
            Some(binding) => {
                let consumer = crate::dependency_references::ConsumerLane::observe(checkout)?;
                let expected = json!({"task_id":binding.task_id,
                    "lane":{"path":binding.lane_path,"device":binding.lane_device,"inode":binding.lane_inode},
                    "lease_generation":binding.lane_lease_generation,"lease_sha256":binding.lane_lease_sha256});
                if consumer.binding() != expected {
                    return Err(rejected("isolated_storage_parent_consumer_mismatch"));
                }
                let store = crate::FileTaskStore::open(&binding.store_root)?;
                let owner = crate::reservation::ReferenceOwnerV1 {
                    task_id: binding.task_id.clone(),
                    generation: binding.reservation_generation,
                    owner_nonce: binding.owner_nonce.clone(),
                    ledger_revision: binding.ledger_revision,
                };
                Some((store, owner, consumer))
            }
            None => None,
        };
        let status = git(
            checkout,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=all",
            ],
            &[],
        )?;
        if !crate::canonical::only_staged_changes(&status) {
            return Err(rejected("isolated_candidate_worktree_differs_from_index"));
        }
        let tree = String::from_utf8(git(checkout, &["write-tree"], &[])?)
            .map_err(|_| rejected("isolated_tree_unreadable"))?
            .trim()
            .to_string();
        if !(tree.len() == 40 || tree.len() == 64) || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(rejected("isolated_tree_unreadable"));
        }
        let objects = String::from_utf8(git(
            checkout,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
            &[],
        )?)
        .map_err(|_| rejected("isolated_objects_unreadable"))?
        .trim()
        .to_string();
        let format = String::from_utf8(git(checkout, &["rev-parse", "--show-object-format"], &[])?)
            .map_err(|_| rejected("isolated_objects_unreadable"))?
            .trim()
            .to_string();

        let base_tree = crate::runner::git_oid(
            &git(checkout, &["rev-parse", "--verify", "HEAD^{tree}"], &[])?,
            &format,
        )?;
        let root = private_dir(root)?;
        let root_identity = {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::symlink_metadata(&root)?;
            (meta.dev(), meta.ino())
        };
        let git_dir = root.join("copy.git");
        let index = root.join("copy.index");
        let copy = root.join("workspace");
        // A private repository reading the checkout's objects (read only),
        // with every converting attribute unset; the gates cannot reach it.
        git(
            &root,
            &[
                "init",
                "--bare",
                "--quiet",
                &format!("--object-format={format}"),
                text(&git_dir)?,
            ],
            &[],
        )?;
        domain::write_new(
            &git_dir.join("objects/info/alternates"),
            format!("{objects}\n").as_bytes(),
        )?;
        crate::runner::write_raw_attributes(&git_dir)?;
        fs::create_dir(&copy)?;
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o700))?;
        let git_dir_text = text(&git_dir)?.to_string();
        let copy_text = text(&copy)?.to_string();
        // #195 R2: the copy is made of APFS clones of the checkout's files
        // (its working tree equals the index tree, checked above), each
        // checked against the tree by git and rewritten from the objects when
        // it differs; with no clone made, git writes the copy as before.
        let cloned = clone_tree(checkout, &copy, &git_dir_text, &tree);
        let verified = if cloned.files > 0 {
            let mut command = domain::git_script_command(
                &copy,
                crate::tree_clone::CHECK_CLONE_SCRIPT,
                &[&git_dir_text, &copy_text, &tree],
            );
            command.env("GIT_INDEX_FILE", &index);
            let output = command
                .output()
                .map_err(|_| rejected("isolated_git_unavailable"))?;
            let verdict = match output.stdout.as_slice() {
                b"verified_clone\n" => "verified_clone",
                b"rewritten_by_git\n" => "rewritten_by_git",
                _ => "",
            };
            if !output.status.success() || verdict.is_empty() {
                return Err(rejected("isolated_git_failed:check-clone"));
            }
            Some(verdict)
        } else {
            git(
                &copy,
                &[
                    "--git-dir",
                    &git_dir_text,
                    "--work-tree",
                    &copy_text,
                    "read-tree",
                    "--reset",
                    "-u",
                    &tree,
                ],
                &[("GIT_INDEX_FILE", &index)],
            )?;
            None
        };
        let copy_record = cloned.record(verified);
        if copy.join(".git").exists() {
            return Err(rejected("isolated_copy_has_git_directory"));
        }

        // The toolchain the tree pins, installed and trusted.
        let pinned = |name: &str| -> Result<Option<Vec<u8>>, TaskError> {
            let path = copy.join(name);
            if path.is_file() {
                Ok(Some(regular(&path, 64 * 1024)?))
            } else {
                Ok(None)
            }
        };
        let channel = cargo_domain::pinned_channel(
            pinned("rust-toolchain")?.as_deref(),
            pinned("rust-toolchain.toml")?.as_deref(),
        )?;
        let toolchain = cargo_domain::rust_toolchain_for(&channel)?;

        // The shared dependency area of the tree's Cargo.lock, opened and
        // checked against its seal, read only to the gates; only the cargo
        // home pointing at it is this lane's.
        let cargo_home = private_dir(&root.join("cargo-home"))?;
        let lock = if copy.join("Cargo.lock").is_file() {
            Some(regular(
                &copy.join("Cargo.lock"),
                crate::deps::MAX_LOCK_BYTES,
            )?)
        } else {
            None
        };
        // No storage reservation here (#195 review): the lane only opens a
        // published area. One is missing only when the tree's Cargo.lock
        // differs from the Task's, whose area the Task built under its
        // reservation before the cycle (the Task refuses such a cycle anyway:
        // the gate lane's area must be the one it prepared).
        let consumer = match &storage_parts {
            Some((store, owner, consumer)) => crate::dependency_references::Consumer::Borrowed {
                store,
                owner,
                consumer,
            },
            None => crate::dependency_references::Consumer::Unregistered,
        };
        let (dependencies, prepared) = crate::deps::prepare_published_for_consumer(
            lock.as_deref(),
            dependency_areas,
            &[&cargo_home],
            &|| Ok(()),
            consumer,
        );
        let prepared = prepared?;
        let vendor = prepared.vendor.clone();
        let storage_parent = match (storage_parts, storage_context) {
            (Some((store, parent, consumer)), Some(binding)) => {
                let area = vendor
                    .parent()
                    .ok_or_else(|| rejected("isolated_dependency_area_missing"))?
                    .to_path_buf();
                let key = dependencies["area"]["key"]
                    .as_str()
                    .ok_or_else(|| rejected("isolated_dependency_key_missing"))?
                    .to_owned();
                let identity = kagiroi_host_admission::dir_identity(&area)?;
                let borrow = StorageBorrow {
                    store,
                    parent,
                    consumer,
                    binding,
                    area,
                    key,
                    identity,
                };
                borrow.check()?;
                Some(borrow)
            }
            (None, None) => None,
            _ => return Err(rejected("isolated_storage_parent_incomplete")),
        };
        let sandbox = CargoSandbox {
            workspace: fs::canonicalize(&copy)?,
            target_dir: private_dir(&root.join("target"))?,
            tmp_dir: private_dir(&root.join("tmp"))?,
            cargo_home,
            toolchain: toolchain.clone(),
            read_only: vec![vendor.clone()],
        };
        let record = json!({
            "schema": "kagiroi.isolated_candidate_lane.v1",
            "candidate_execution": SEATBELT_RUST_CARGO,
            "execution_domain": EXECUTION_DOMAIN,
            "tree": tree,
            "base_tree": base_tree,
            "object_format": format,
            "toolchain": {"channel": channel, "path": toolchain},
            "dependencies": dependencies,
            "copy_has_git": false,
            "copy": copy_record,
            "network": "not_used",
            // The build-artifact settings every run gets (the host bounded gate's
            // definition), and per run the decision for its argv.
            "cargo_artifact_policy": crate::cargo_artifact_policy::summary(),
            "runs": [],
            "acceptance_eligible": false,
            "release_proof": false,
        });
        Ok(GateLane {
            checkout: checkout.to_owned(),
            base_tree,
            candidate_tree: tree,
            root,
            root_identity,
            ends_unconfirmed: 0,
            seed_claim_held: false,
            copy,
            git_dir,
            index,
            sandbox,
            vendor,
            vendor_digest: prepared.digest,
            runs: 0,
            ram_grant: None,
            ram_grant_check: None,
            managed_parent,
            storage_parent,
            seed: SeedState::Off,
            record,
        })
    }

    fn check_document_trees(&self) -> Result<(), TaskError> {
        let raw = git(
            &self.root,
            &[
                "--git-dir",
                text(&self.git_dir)?,
                "diff-tree",
                "--no-commit-id",
                "--raw",
                "--no-abbrev",
                "-r",
                "-z",
                "--no-renames",
                &self.base_tree,
                &self.candidate_tree,
                "--",
            ],
            &[],
        )?;
        let diff = autogenesis_core::impact_manifest::parse_tracked_diff(&raw)
            .map_err(|_| rejected("isolated_document_path_invalid"))?;
        if diff.paths.is_empty() {
            return Err(rejected("isolated_document_diff_required"));
        }
        if diff.paths.iter().any(|p| {
            !p.starts_with("docs/")
                || !p.ends_with(".md")
                || !(diff.modified_regular.contains(p)
                    || diff.added_regular.contains(p)
                    || diff.deleted_regular.contains(p))
        }) {
            return Err(rejected("isolated_document_evaluator_changed"));
        }
        Ok(())
    }

    /// #239 P4: reads the checkout's gate target seed opt-in (none: nothing
    /// changes; a linked worktree, whose `.git` is a file, has none) and
    /// prepares the seed of its gate: the store it names, this lane's Task
    /// lane (a managed lane only: an opt-in on an unmanaged lane is a typed
    /// block), and the base commit's Cargo inputs, which must be the
    /// checkout's HEAD (the candidate is in the index only) with the
    /// toolchain the copy pins. Anything that does not hold decides the
    /// gate's outcome now (typed); an unreadable opt-in is an error.
    /// `planned`: the cycle's isolated gates (argv); when they contain the
    /// opted-in gate, its seed is decided before the first of them runs.
    pub fn enable_target_seed(
        &mut self,
        checkout: &Path,
        base: Option<&str>,
        planned: &[Vec<String>],
    ) -> Result<(), TaskError> {
        let Some(opt_in) = crate::gate_seed::read_opt_in(checkout)? else {
            return Ok(());
        };
        let gate_args = opt_in.gate_args.clone();
        let decided = |outcome: String| SeedState::Decided {
            gate_args: gate_args.clone(),
            outcome,
        };
        let state = (|| -> SeedState {
            // The Task runtime writes an opt-in only into a managed lane:
            // one here without the lane's Task storage context does not
            // match its authority.
            let Some(storage) = &self.storage_parent else {
                return decided("blocked:seed_lane_unmanaged".into());
            };
            let Ok(checkout) = fs::canonicalize(checkout) else {
                return decided("blocked:seed_input_unknown:checkout_unresolved".into());
            };
            let store = match crate::sealed_store::SealedStore::open(
                &opt_in.store_root,
                &opt_in.policy_sha256,
            ) {
                Ok(store) => store,
                Err(error) => return decided(format!("blocked:seed_store_anomaly:{error}")),
            };
            let Some(base) = base else {
                return decided("blocked:seed_base_unknown".into());
            };
            let resolve = |rev: &str| -> Option<String> {
                git(
                    &checkout,
                    &["rev-parse", "--verify", "--end-of-options", rev],
                    &[],
                )
                .ok()
                .and_then(|out| String::from_utf8(out).ok())
                .map(|out| out.trim().to_string())
            };
            let (Some(commit), Some(head)) = (
                resolve(&format!("{base}^{{commit}}")),
                resolve("HEAD^{commit}"),
            ) else {
                return decided("blocked:seed_input_unknown:base_unresolved".into());
            };
            if commit != head {
                return decided("blocked:seed_base_not_head".into());
            }
            let layout =
                match crate::gate_seed_tree::base_layout(&self.root, &self.git_dir, &commit) {
                    Ok(layout) => layout,
                    Err(error) => return decided(format!("blocked:{error}")),
                };
            for name in ["rust-toolchain", "rust-toolchain.toml"] {
                let copied = fs::read(self.copy.join(name)).ok();
                if copied.as_deref() != layout.file(name) {
                    return decided(
                        "blocked:seed_input_unsupported:toolchain_differs_from_base".into(),
                    );
                }
            }
            let binding = &storage.binding;
            // The lane's identity a restart keeps (its inode, which the
            // storage context names, and its birth time; never its device
            // number: PR #259 external review 2, P1-A).
            let lane_identity = match fs::symlink_metadata(&binding.lane_path)
                .map_err(TaskError::from)
                .and_then(|meta| {
                    use std::os::unix::fs::MetadataExt;
                    if !meta.is_dir() || meta.ino() != binding.lane_inode {
                        return Err(rejected("lane_identity_changed"));
                    }
                    crate::sealed_store::dir_identity(&meta)
                }) {
                Ok(identity) => identity,
                Err(error) => return decided(format!("blocked:seed_lane_unconfirmed:{error}")),
            };
            SeedState::On(Box::new(crate::gate_seed::SeedLane {
                checkout,
                opt_in: opt_in.clone(),
                store,
                lane: crate::sealed_store::LaneBinding {
                    task_id: binding.task_id.clone(),
                    lane_path: binding.lane_path.clone(),
                    lane_identity,
                    lease_generation: binding.lane_lease_generation,
                    lease_sha256: binding.lane_lease_sha256.clone(),
                },
                base: layout,
                used: false,
                // The plan's isolated gates (`planned`): when the opted-in
                // gate is one of them, its seed is decided before the first
                // of them runs (see `seed_run`).
                early_due: planned.contains(&opt_in.gate_args),
                early_outcome: None,
            }))
        })();
        self.record["target_seed"] = match &state {
            SeedState::On(seed) => crate::gate_seed::lane_record(seed),
            SeedState::Decided { outcome, .. } => json!({
                "enabled": false, "gate_args": gate_args, "outcome": outcome,
                "store": opt_in.store_root, "acceptance_eligible": false, "release_proof": false,
            }),
            SeedState::Off => Value::Null,
        };
        self.seed = state;
        Ok(())
    }

    /// #239 P4: the opted-in gate's command as its own run would prepare it
    /// (the same sandbox, settings and admission), for the seed's key when
    /// the seed is decided before another gate runs first. It is never run;
    /// its profile and receipt names (`gate-0`) are no run's.
    fn seed_gate_command(
        &self,
        gate_args: &[String],
        deadline: Instant,
    ) -> Result<PreparedGate, TaskError> {
        let nonce = self
            .managed_parent
            .as_ref()
            .map(|parent| {
                parent
                    .prepare_cargo_child()
                    .map(|p| p.expected_spec_nonce().to_string())
            })
            .transpose()
            .map_err(|e| rejected(format!("isolated_admission_prepare_refused:{e}")))?;
        let argv: Vec<&str> = gate_args.iter().map(String::as_str).collect();
        let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        let resources = self
            .sandbox
            .jobs_settings(&argv, parallelism)
            .and_then(|settings| match &self.ram_grant {
                Some(grant) => cargo_domain::Resources::granted(&settings, grant, parallelism),
                None => Ok(cargo_domain::Resources::unmanaged(&settings, parallelism)),
            })?;
        self.prepare_gate_command(&argv, &resources, 0, deadline, nonce.as_deref())
    }

    fn prepare_gate_command(
        &self,
        argv: &[&str],
        resources: &cargo_domain::Resources,
        run: u32,
        deadline: Instant,
        nonce: Option<&str>,
    ) -> Result<PreparedGate, TaskError> {
        let test_runner = if cargo_domain::InputTestRunner::applies_to(argv) {
            Some(self.input_test_runner()?)
        } else {
            None
        };
        let command = cargo_domain::cargo_command_with_nonce(
            &self.sandbox,
            argv,
            cargo_domain::Artifacts::Verification,
            resources,
            &self.root.join(format!("gate-{run}.sb")),
            &self.root.join(format!("gate-{run}.supervisor.json")),
            deadline,
            nonce,
            test_runner.as_ref(),
        )?;
        Ok(PreparedGate {
            command,
            test_runner,
        })
    }

    fn input_test_runner(&self) -> Result<cargo_domain::InputTestRunner, TaskError> {
        use autogenesis_core::source_context::{
            self, ContextRequest, SourceRole, ViewKind, ViewRequest,
        };
        use kagiroi_broker::entry_lock;
        let contract = entry_lock::Contract::compiled()
            .ok_or_else(|| rejected("input_test_runner_contract_invalid"))?;
        let path = self.checkout.join(&contract.entry);
        entry_lock::verify(&contract, &path, &self.checkout, || {
            git(&self.checkout, &contract.ls_tree_args(), &[]).ok()
        })
        .map_err(|block| {
            rejected(format!(
                "input_test_runner_unverified:{}",
                contract.reason(block.key)
            ))
        })?;
        let tree = self.record["tree"]
            .as_str()
            .ok_or_else(|| rejected("input_test_tree_unknown"))?;
        let nonce = kagiroi_broker::hostproc::random_hex(16)
            .ok_or_else(|| rejected("input_test_nonce_unavailable"))?;
        let id = format!("input-test-{}", self.runs);
        let request = ContextRequest {
            role: SourceRole::TestSourceView,
            root: &self.sandbox.workspace,
            view: ViewRequest::Attested {
                kind: ViewKind::GitTree,
                digest: tree,
            },
            attempt_id: &id,
            attempt_nonce: &nonce,
            read: &["."],
            write: &[],
            write_external: &[],
        };
        let value = source_context::launch_grant(&request).map_err(|e| rejected(e.to_string()))?;
        let grant = source_context::launch::seal(&value, &self.root)
            .map_err(|e| rejected(e.to_string()))?;
        Ok(cargo_domain::InputTestRunner { path, grant })
    }

    /// Grants the lane's next gates host RAM from an arbiter (see
    /// [`crate::host_ram`]). Without a grant a gate keeps the generic sandbox
    /// stop and Cargo's own jobs.
    #[cfg(test)]
    pub(crate) fn set_ram_grant(&mut self, grant: Option<cargo_domain::RamGrant>) {
        self.ram_grant = grant;
        self.ram_grant_check = None;
    }

    /// Grants the lane's next gates what a host ledger check found: the
    /// verified entry of this lane's `development_cycle` stage less the
    /// controller's headroom, or nothing (the generic budget). Each run
    /// records the check.
    pub fn use_stage_grant(&mut self, check: &crate::host_ram::StageGrantCheck) {
        // Managed cycles take their grant from the original broker owner.
        // A legacy Task handoff must not override that requirement, including
        // when its validation happens to fail or name a larger budget.
        if self.managed_parent.is_some() {
            return;
        }
        self.ram_grant = check.grant().cloned();
        self.ram_grant_check = Some(check.record.clone());
    }

    /// Runs `cargo <args>` (from [`cargo_gate_args`]) in the lane, then
    /// checks that the copy and the dependency area are unchanged.
    pub fn run(
        &mut self,
        args: &[String],
        deadline: Instant,
        output_cap: u64,
    ) -> Result<GateRun, TaskError> {
        match self.run_with_reuse(args, deadline, output_cap, None)? {
            GateRunResult::Fresh(run) => Ok(run),
            GateRunResult::Reused(_) => Err(rejected("isolated_unrequested_reuse")),
        }
    }

    /// The explicit Task-recorded diagnostic hook observes the prepared
    /// command before child admission. Existing callers stay fresh-only.
    pub fn run_with_reuse(
        &mut self,
        args: &[String],
        deadline: Instant,
        output_cap: u64,
        mut reuse: Option<crate::verification_reuse_execution::PowerReuseAttempt<'_>>,
    ) -> Result<GateRunResult, TaskError> {
        self.runs += 1;
        if let Some(storage) = &self.storage_parent {
            storage.check()?;
        }
        let preparation = self
            .managed_parent
            .as_ref()
            .map(|parent| parent.prepare_cargo_child())
            .transpose()
            .map_err(|e| rejected(format!("isolated_admission_prepare_refused:{e}")))?;
        if let Some(preparation) = &preparation {
            if preparation.per_job_memory_bytes() != cargo_domain::PER_JOB_MEMORY_BYTES {
                return Err(rejected("isolated_admission_job_policy_mismatch"));
            }
            self.ram_grant = Some(cargo_domain::RamGrant {
                bytes: preparation.budget_bytes(),
                record: json!({"source":"validated_broker_parent","root_accounted_once":true}),
            });
            self.ram_grant_check = Some(
                json!({"managed":true,"source":"inherited_fd_201","bytes":preparation.budget_bytes()}),
            );
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        // Decided before the child starts, from every setting of Cargo's jobs
        // the child would read (argv, `--config`, config files it can see);
        // jobs above the grant are refused here.
        let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        let resources = self
            .sandbox
            .jobs_settings(&argv, parallelism)
            .and_then(|settings| match &self.ram_grant {
                Some(grant) => cargo_domain::Resources::granted(&settings, grant, parallelism),
                None => Ok(cargo_domain::Resources::unmanaged(&settings, parallelism)),
            });
        let resources = match resources {
            Ok(resources) => resources,
            Err(error) => {
                if let Some(runs) = self.record["runs"].as_array_mut() {
                    runs.push(json!({
                        "run": self.runs, "cargo_args": args,
                        "refused_before_start": error.to_string(),
                        "ram_grant_check": self.ram_grant_check,
                    }));
                }
                return Err(error);
            }
        };
        if let Some(runs) = self.record["runs"].as_array_mut() {
            runs.push(json!({
                "run": self.runs,
                "cargo_args": args,
                "cargo_artifact_policy":
                    crate::cargo_artifact_policy::for_cargo_args(&argv).record(),
                "resources": resources.record,
                "ram_grant_check": self.ram_grant_check,
            }));
        }
        if cargo_domain::InputTestRunner::document_gate(&argv) {
            self.check_document_trees()?;
            let lint_git = self.sandbox.tmp_dir.join("document.git");
            if !lint_git.try_exists()? {
                let format = git(&self.checkout, &["rev-parse", "--show-object-format"], &[])?;
                let format = std::str::from_utf8(&format)
                    .map_err(|_| rejected("isolated_objects_unreadable"))?
                    .trim();
                git(
                    &self.root,
                    &[
                        "init",
                        "--bare",
                        "--template=",
                        "--quiet",
                        &format!("--object-format={format}"),
                        text(&lint_git)?,
                    ],
                    &[],
                )?;
                fs::copy(&self.index, lint_git.join("index"))?;
            }
        }
        let gate = self.prepare_gate_command(
            &argv,
            &resources,
            self.runs,
            deadline,
            preparation.as_ref().map(|p| p.expected_spec_nonce()),
        )?;
        // #239 P4: the opted-in gate's seed, before its child (and before
        // any reuse decision: a seeded run is never reuse evidence); before
        // the first isolated gate when the plan runs another gate first.
        let early_command = match &self.seed {
            SeedState::On(seed) if seed.early_due && seed.opt_in.gate_args.as_slice() != args => {
                Some(self.seed_gate_command(&seed.opt_in.gate_args, deadline))
            }
            _ => None,
        };
        let seeded = seed_run(
            SeedRunLane {
                parent: self.managed_parent.as_ref(),
                storage: self.storage_parent.as_ref(),
                root: &self.root,
                sandbox: &self.sandbox,
                vendor: &self.vendor,
                vendor_digest: &self.vendor_digest,
                dependencies: self.record["dependencies"].clone(),
            },
            &mut self.seed,
            &mut self.record,
            &mut self.ends_unconfirmed,
            &mut self.seed_claim_held,
            args,
            &gate,
            early_command,
            deadline,
            output_cap,
            reuse.is_some(),
        )?;
        let PreparedGate {
            mut command,
            test_runner,
        } = gate;
        if let Some(attempt) = reuse.as_mut() {
            let session = &mut *attempt.source;
            let observation =
                session.prepare(&command, &self.vendor, &self.vendor_digest, deadline)?;
            // #312 review P2-4: the observation's gate ids are checked where
            // it comes back from the session, before anything stores it.
            let observation = match observation
                .map(|value| {
                    crate::verification_reuse::VerifiedPowerReuse::verify(
                        attempt.planned_gate_id,
                        value,
                    )
                })
                .transpose()
            {
                Ok(observation) => observation,
                Err(error) => {
                    session.refuse_observation(&error.to_string());
                    if let Some(run) = self.record["runs"]
                        .as_array_mut()
                        .and_then(|runs| runs.last_mut())
                    {
                        run["reuse_current_context"] = session.current_record();
                        run["refused_before_start"] = json!(error.to_string());
                    }
                    return Err(error);
                }
            };
            if let Some(run) = self.record["runs"]
                .as_array_mut()
                .and_then(|runs| runs.last_mut())
            {
                run["reuse_current_context"] = session.current_record();
                if let Some(observation) = &observation {
                    run["execution_kind"] = json!("reused_result");
                    run["reuse_observation"] = json!(observation);
                    run["process_executed"] = json!(false);
                }
            }
            if let Some(observation) = observation {
                return Ok(GateRunResult::Reused(observation));
            }
        }
        if let Some(runner) = &test_runner {
            // Attach after any seed work or reuse decision, before admission
            // binds the exact supervisor command that will run this Cargo.
            runner
                .grant
                .attach(&mut command)
                .map_err(|e| rejected(e.to_string()))?;
            if let Some(row) = self.record["runs"]
                .as_array_mut()
                .and_then(|rows| rows.last_mut())
            {
                row["issued_test_source_grant"] = json!({"sha256":runner.grant.sha256(), "runner":runner.path,
                    "view":"issuer_attested_git_tree", "source": self.sandbox.workspace});
            }
        }
        let execution = preparation
            .map(|p| p.bind_and_acquire(&command, kagiroi_broker::signals::pending()))
            .transpose()
            .map_err(|e| rejected(format!("isolated_admission_bind_refused:{e}")))?;
        let started = Instant::now();
        // Counted until the child's end is confirmed: an error here, or a
        // child that was not reaped, leaves the lane's directory in place.
        self.ends_unconfirmed += 1;
        let receipt = if let Some(mut execution) = execution {
            let mut began = false;
            let mut launch = |command: &std::process::Command| -> Result<(), TaskError> {
                if let Some(storage) = &self.storage_parent {
                    storage.check()?;
                }
                execution
                    .begin(command, kagiroi_broker::signals::pending())
                    .map_err(|e| rejected(format!("isolated_admission_launch_refused:{e}")))?;
                began = true;
                Ok(())
            };
            let result = domain::execute_with_start(
                command,
                deadline,
                output_cap,
                || {
                    kagiroi_broker::signals::pending().load(std::sync::atomic::Ordering::SeqCst)
                        != 0
                },
                EXECUTION_DOMAIN,
                &mut launch,
            );
            let missing_wait = result.as_ref().is_ok_and(|receipt| {
                receipt.child_started && receipt.child_reaped && receipt.supervisor_wait.is_none()
            });
            let settlement = match &result {
                Ok(receipt) if !receipt.child_started && !began => execution.not_started(),
                Ok(receipt) if receipt.child_reaped => match &receipt.supervisor_wait {
                    Some(wait) => execution.finish(wait),
                    None => execution.unknown("isolated_original_wait_missing"),
                },
                Err(_) if !began => execution.not_started(),
                _ => execution.unknown("isolated_child_cleanup_unknown"),
            };
            if let Some(run) = self.record["runs"]
                .as_array_mut()
                .and_then(|runs| runs.last_mut())
            {
                run["managed_settlement"] = match &settlement {
                    Ok(value) => value.clone(),
                    Err(e) => json!({"held":true,"error":e.to_string()}),
                };
                if let Ok(receipt) = &result {
                    run["command_receipt"] = json!(receipt);
                }
            }
            settlement.map_err(|e| rejected(format!("isolated_admission_finish_refused:{e}")))?;
            if missing_wait {
                return Err(rejected("isolated_original_wait_missing"));
            }
            if result.is_err() && !began {
                self.ends_unconfirmed -= 1;
            }
            result?
        } else {
            domain::execute(command, deadline, output_cap, || false, EXECUTION_DOMAIN)?
        };
        if receipt.child_reaped {
            self.ends_unconfirmed -= 1;
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let status = git(
            &self.copy,
            &[
                "--git-dir",
                text(&self.git_dir)?,
                "--work-tree",
                text(&self.copy)?,
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=all",
            ],
            &[("GIT_INDEX_FILE", &self.index)],
        )?;
        let tree_kept = crate::canonical::only_staged_changes(&status)
            && crate::deps::vendor_digest(&self.vendor).ok().as_deref()
                == Some(self.vendor_digest.as_str());
        let descendants_survived_exit = descendants_survived_exit(&receipt);
        let peak_observed_tree_resident_bytes = receipt
            .supervisor
            .as_ref()
            .and_then(|supervisor| supervisor.get("peak_observed_tree_resident_bytes"))
            .and_then(Value::as_u64);
        if let Some(run) = self.record["runs"]
            .as_array_mut()
            .and_then(|runs| runs.last_mut())
        {
            run["resources"]["peak_observed_tree_resident_bytes"] =
                json!(peak_observed_tree_resident_bytes);
            run["outcome"] = json!(receipt.outcome);
            run["command_receipt"] = json!(receipt);
            run["tree_kept"] = json!(tree_kept);
            run["descendants_survived_exit"] = json!(descendants_survived_exit);
            if let (Some(key), SeedState::On(seed)) = (&seeded, &self.seed) {
                run["target_seed_after_run"] =
                    crate::gate_seed::after_run(seed, key, &self.sandbox.target_dir);
            }
        }
        if let Some(attempt) = reuse.as_mut() {
            let session = &mut *attempt.source;
            let captured = session.finish_fresh()?;
            if let Some(run) = self.record["runs"]
                .as_array_mut()
                .and_then(|runs| runs.last_mut())
            {
                run["reuse_execution_context"] = captured;
                run["reuse_current_context"] = session.current_record();
            }
        }
        Ok(GateRunResult::Fresh(GateRun {
            peak_observed_tree_resident_bytes,
            descendants_survived_exit,
            exit_code: receipt.exit_code,
            outcome: receipt.outcome,
            stdout: receipt.stdout,
            stderr: receipt.stderr,
            child_reaped: receipt.child_reaped,
            tree_kept,
            elapsed_ms,
        }))
    }

    /// The copy the gates run on.
    pub fn workspace(&self) -> &Path {
        &self.copy
    }

    /// Removes the lane's own directory once its gates have run (#195), and
    /// returns its record with `cleanup`: what was removed (entries,
    /// allocated bytes) and how long it took, or why it was not removed.
    /// Only the directory the lane made is removed: it must still be that
    /// directory (device and inode), and the removal opens every directory
    /// below it without following a link, so nothing outside it is touched
    /// (the shared dependency area is outside it and only named by its
    /// cargo home). It is not removed while a gate's child end is not
    /// confirmed. A removal that stops part way (its budget, a changed
    /// entry, an error) is recorded with its reason and the rest is left to
    /// the Task lane's retirement. The gates' verdicts were made before and
    /// do not depend on it; it never fails.
    pub fn remove_copy(self) -> Value {
        let started = Instant::now();
        let mut record = self.record;
        let mut cleanup = json!({
            "scope": "the isolated lane's own directory: copy, target, cargo home, temporary directory",
            "path": self.root, "identity": {"dev": self.root_identity.0, "ino": self.root_identity.1},
            "acceptance_eligible": false, "release_proof": false,
        });
        let current = {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(&self.root).map(|meta| (meta.is_dir(), meta.dev(), meta.ino()))
        };
        let refusal = if self.ends_unconfirmed > 0 {
            Some("isolated_lane_gate_end_unconfirmed")
        } else if self.seed_claim_held {
            Some("isolated_lane_seed_claim_held")
        } else {
            match current {
                Ok((true, dev, ino)) if (dev, ino) == self.root_identity => None,
                Ok(_) => Some("isolated_lane_identity_changed"),
                Err(_) => Some("isolated_lane_unreadable"),
            }
        };
        if let Some(reason) = refusal {
            cleanup["status"] = json!("kept");
            cleanup["reason"] = json!(reason);
        } else {
            let budget = crate::maintenance_budget::MaintenanceBudget::new(
                crate::maintenance_budget::MaintenanceLimits::default(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
            let (result, entries, bytes) =
                crate::closeout::remove_tree_measured(&self.root, &budget);
            cleanup["removed_entries"] = json!(entries);
            cleanup["removed_allocated_bytes"] = json!(bytes);
            match result {
                Ok(()) => cleanup["status"] = json!("removed"),
                Err(error) => {
                    cleanup["status"] = json!(if entries > 0 {
                        "partly_removed"
                    } else {
                        "kept"
                    });
                    cleanup["reason"] = json!(error.to_string());
                }
            }
        }
        cleanup["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        record["cleanup"] = cleanup;
        record
    }
}

/// The parts of a gate lane the seed of a run reads.
struct SeedRunLane<'a> {
    parent: Option<&'a kagiroi_broker::host_admission::ParentCapability>,
    storage: Option<&'a StorageBorrow>,
    root: &'a Path,
    sandbox: &'a CargoSandbox,
    vendor: &'a Path,
    vendor_digest: &'a str,
    /// The lane's dependency record (`record["dependencies"]`).
    dependencies: Value,
}

/// #239 P4: the seed of a run, when its argv is the opted-in gate's: placed
/// into the empty target before the gate's child, or the typed reason it was
/// not, recorded in the run. A blocked seed refuses the run. Returns the key
/// of a placed seed.
///
/// When the cycle's plan contains the opted-in gate and another isolated
/// gate runs first, the seed is decided before that first gate, while the
/// shared target is still empty (eligibility, join, build and placement, with
/// `early_command`, the opted-in gate's own prepared command): the later
/// gates run on top of the placed seed, and the opted-in gate's run records
/// that outcome (`placement_timing: before_first_isolated_gate`) and its
/// after-run difference. A block there refuses that first run. A target that
/// is genuinely not empty at that point is still a typed miss.
///
/// A lane with a seed opt-in never runs a gate with a reuse session (any
/// gate: a seed changes the lane's shared target, so no later run of the
/// lane is reuse evidence either); such a run is refused, typed, before its
/// child. The Task runtime never configures both.
#[allow(clippy::too_many_arguments)]
fn seed_run(
    lane: SeedRunLane<'_>,
    seed: &mut SeedState,
    record: &mut Value,
    ends_unconfirmed: &mut u32,
    claim_held: &mut bool,
    args: &[String],
    command: &PreparedGate,
    early_command: Option<Result<PreparedGate, TaskError>>,
    deadline: Instant,
    output_cap: u64,
    reuse_active: bool,
) -> Result<Option<String>, TaskError> {
    let gate_args = match &*seed {
        SeedState::Off => return Ok(None),
        SeedState::Decided { gate_args, .. } => gate_args.clone(),
        SeedState::On(seed) => seed.opt_in.gate_args.clone(),
    };
    if reuse_active {
        let refusal = "isolated_gate_seed_reuse_exclusive";
        if let Some(run) = last_run(record) {
            run["refused_before_start"] = json!(refusal);
        }
        return Err(rejected(refusal));
    }
    // The placement before the first isolated gate (see above).
    if let SeedState::On(on) = seed
        && on.early_due
    {
        on.early_due = false;
        if gate_args.as_slice() != args {
            let mut outcome = match early_command {
                Some(Ok(early)) => place_seed(
                    &lane,
                    on,
                    ends_unconfirmed,
                    &gate_args,
                    &early,
                    deadline,
                    output_cap,
                ),
                Some(Err(error)) => crate::gate_seed::Outcome::Blocked(
                    format!("seed_input_unknown:early_command:{error}"),
                    json!({}),
                )
                .record(),
                None => crate::gate_seed::Outcome::Blocked(
                    "seed_input_unknown:early_command_missing".into(),
                    json!({}),
                )
                .record(),
            };
            outcome["placement_timing"] = json!("before_first_isolated_gate");
            outcome["placed_before_cargo_args"] = json!(args);
            if let Some(run) = last_run(record) {
                outcome["placed_before_run"] = run["run"].clone();
                run["target_seed_placement"] = outcome.clone();
            }
            if record["target_seed"].is_object() {
                record["target_seed"]["placement"] = outcome.clone();
            }
            if outcome["claim_held"] == true || outcome["claim_end"]["claim_held"] == true {
                *claim_held = true;
            }
            let text = outcome["outcome"].as_str().unwrap_or_default().to_string();
            on.early_outcome = Some(outcome);
            if let Some(reason) = text.strip_prefix("blocked:") {
                return Err(rejected(format!("isolated_gate_seed_blocked:{reason}")));
            }
            return Ok(None);
        }
    }
    if gate_args.as_slice() != args {
        return Ok(None);
    }
    let outcome = match seed {
        SeedState::Off => return Ok(None),
        SeedState::Decided { outcome, .. } => json!({"outcome": outcome,
            "acceptance_eligible": false, "release_proof": false}),
        SeedState::On(on) => match on.early_outcome.take() {
            // Decided before the first isolated gate: recorded here, on the
            // opted-in gate's own run (its claim was handled then).
            Some(early) => early,
            None => {
                let outcome = place_seed(
                    &lane,
                    on,
                    ends_unconfirmed,
                    args,
                    command,
                    deadline,
                    output_cap,
                );
                // A claim the run could not end keeps the lane's directory
                // (and the producer's original receipt in it) for the Task
                // runtime's close.
                if outcome["claim_held"] == true || outcome["claim_end"]["claim_held"] == true {
                    *claim_held = true;
                }
                outcome
            }
        },
    };
    let text = outcome["outcome"].as_str().unwrap_or_default().to_string();
    if let Some(run) = last_run(record) {
        run["target_seed"] = outcome.clone();
    }
    if let Some(reason) = text.strip_prefix("blocked:") {
        return Err(rejected(format!("isolated_gate_seed_blocked:{reason}")));
    }
    Ok((text == "placed")
        .then(|| outcome["key"].as_str().map(String::from))
        .flatten())
}

/// The lane record's last run.
fn last_run(record: &mut Value) -> Option<&mut Value> {
    record["runs"]
        .as_array_mut()
        .and_then(|runs| runs.last_mut())
}

/// Runs the seed of the opted-in gate (`gate_args`, prepared as
/// `gate_command`) for the lane's empty target: its outcome record.
#[allow(clippy::too_many_arguments)]
fn place_seed(
    lane: &SeedRunLane<'_>,
    seed: &mut crate::gate_seed::SeedLane,
    ends_unconfirmed: &mut u32,
    gate_args: &[String],
    gate: &PreparedGate,
    deadline: Instant,
    output_cap: u64,
) -> Value {
    let dependencies = lane.dependencies.clone();
    let mut child = LaneSeedChild {
        parent: lane.parent,
        storage: lane.storage,
        ends_unconfirmed,
        output_cap,
    };
    let stop = || kagiroi_broker::signals::pending().load(std::sync::atomic::Ordering::SeqCst) != 0;
    let checkout = seed.checkout.clone();
    let inputs = crate::gate_seed::RunInputs {
        checkout: &checkout,
        root: lane.root,
        target: &lane.sandbox.target_dir,
        gate_args,
        gate_command: &gate.command,
        test_runner: gate.test_runner.as_ref(),
        dependencies: &dependencies,
        vendor: lane.vendor,
        vendor_digest: lane.vendor_digest,
        toolchain: &lane.sandbox.toolchain,
        deadline,
        stop: &stop,
    };
    crate::gate_seed::ensure(seed, &inputs, &mut child).record()
}

/// The producer child of a gate target seed (#239 P4), run the way the
/// lane runs a gate: with the inherited parent capability's settlement when
/// the lane is managed, and counted in `ends_unconfirmed` until its end is
/// confirmed.
struct LaneSeedChild<'a> {
    parent: Option<&'a kagiroi_broker::host_admission::ParentCapability>,
    storage: Option<&'a StorageBorrow>,
    ends_unconfirmed: &'a mut u32,
    output_cap: u64,
}

impl crate::gate_seed::SeedChild for LaneSeedChild<'_> {
    fn run(
        &mut self,
        sandbox: &CargoSandbox,
        argv: &[String],
        files: &crate::gate_seed::ProducerFiles,
        deadline: Instant,
        prepared: &mut dyn FnMut(&crate::gate_seed::PreparedChild) -> Result<(), TaskError>,
    ) -> crate::gate_seed::ChildEnd {
        use crate::gate_seed::ChildEnd;
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let preparation = match self.parent.map(|p| p.prepare_cargo_child()).transpose() {
            Ok(preparation) => preparation,
            Err(error) => {
                return ChildEnd::NotStarted(format!("admission_prepare_refused:{error}"));
            }
        };
        let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        let resources = sandbox
            .jobs_settings(&refs, parallelism)
            .and_then(|settings| match &preparation {
                Some(p) => cargo_domain::Resources::granted(
                    &settings,
                    &cargo_domain::RamGrant {
                        bytes: p.budget_bytes(),
                        record: json!({"source":"validated_broker_parent","root_accounted_once":true}),
                    },
                    parallelism,
                ),
                None => Ok(cargo_domain::Resources::unmanaged(&settings, parallelism)),
            });
        let resources = match resources {
            Ok(resources) => resources,
            Err(error) => return ChildEnd::NotStarted(format!("resources_refused:{error}")),
        };
        let command = match cargo_domain::cargo_command_with_nonce(
            sandbox,
            &refs,
            cargo_domain::Artifacts::Verification,
            &resources,
            &files.profile,
            &files.receipt,
            deadline,
            preparation.as_ref().map(|p| p.expected_spec_nonce()),
            None,
        ) {
            Ok(command) => command,
            Err(error) => return ChildEnd::NotStarted(format!("command_refused:{error}")),
        };
        let spec = match crate::gate_seed::PreparedChild::of(&command) {
            Ok(spec) => spec,
            Err(error) => return ChildEnd::NotStarted(error.to_string()),
        };
        if let Err(error) = prepared(&spec) {
            return ChildEnd::NotStarted(format!("intent_unwritten:{error}"));
        }
        let cancel =
            || kagiroi_broker::signals::pending().load(std::sync::atomic::Ordering::SeqCst) != 0;
        let mut record = json!({"resources": resources.record, "argv": argv});
        let receipt = match preparation {
            Some(preparation) => {
                let execution = match preparation
                    .bind_and_acquire(&command, kagiroi_broker::signals::pending())
                {
                    Ok(execution) => execution,
                    Err(error) => {
                        return ChildEnd::NotStarted(format!("admission_bind_refused:{error}"));
                    }
                };
                *self.ends_unconfirmed += 1;
                let mut execution = execution;
                let mut began = false;
                let storage = self.storage;
                let mut launch = |command: &std::process::Command| -> Result<(), TaskError> {
                    if let Some(storage) = storage {
                        storage.check()?;
                    }
                    execution
                        .begin(command, kagiroi_broker::signals::pending())
                        .map_err(|e| rejected(format!("isolated_admission_launch_refused:{e}")))?;
                    began = true;
                    Ok(())
                };
                let result = domain::execute_with_start(
                    command,
                    deadline,
                    self.output_cap,
                    cancel,
                    EXECUTION_DOMAIN,
                    &mut launch,
                );
                let missing_wait = result.as_ref().is_ok_and(|receipt| {
                    receipt.child_started
                        && receipt.child_reaped
                        && receipt.supervisor_wait.is_none()
                });
                let settlement = match &result {
                    Ok(receipt) if !receipt.child_started && !began => execution.not_started(),
                    Ok(receipt) if receipt.child_reaped => match &receipt.supervisor_wait {
                        Some(wait) => execution.finish(wait),
                        None => execution.unknown("isolated_original_wait_missing"),
                    },
                    Err(_) if !began => execution.not_started(),
                    _ => execution.unknown("isolated_child_cleanup_unknown"),
                };
                record["managed_settlement"] = match &settlement {
                    Ok(value) => value.clone(),
                    Err(e) => json!({"held":true,"error":e.to_string()}),
                };
                if let Ok(receipt) = &result {
                    record["command_receipt"] = json!(receipt);
                }
                if let Err(error) = settlement {
                    return ChildEnd::Unknown(format!("admission_finish_refused:{error}"), record);
                }
                if missing_wait {
                    return ChildEnd::Unknown("isolated_original_wait_missing".into(), record);
                }
                match result {
                    Err(error) if !began => {
                        *self.ends_unconfirmed -= 1;
                        return ChildEnd::NotStarted(format!("launch_refused:{error}"));
                    }
                    Err(error) => return ChildEnd::Unknown(error.to_string(), record),
                    Ok(receipt) => receipt,
                }
            }
            None => {
                *self.ends_unconfirmed += 1;
                match domain::execute(command, deadline, self.output_cap, cancel, EXECUTION_DOMAIN)
                {
                    Ok(receipt) => receipt,
                    Err(error) => return ChildEnd::Unknown(error.to_string(), record),
                }
            }
        };
        record["command_receipt"] = json!(receipt);
        if !receipt.child_reaped {
            return ChildEnd::Unknown(format!("child_not_reaped:{}", receipt.outcome), record);
        }
        *self.ends_unconfirmed -= 1;
        ChildEnd::Confirmed {
            survivors: descendants_survived_exit(&receipt),
            exit_code: receipt.exit_code,
            outcome: receipt.outcome,
            stdout: receipt.stdout,
            record,
        }
    }
}

/// Whether descendants of the gate were still running when it exited on its
/// own. The supervisor observes them before it sends any stop signal
/// (`descendants_alive_after_exit_count`); what the stop then records does not
/// matter, since a group kill can end them before they are signalled one by
/// one. A missing or unreadable observation counts as survived.
fn descendants_survived_exit(receipt: &domain::CommandReceipt) -> bool {
    receipt.outcome == "exited"
        && receipt
            .supervisor
            .as_ref()
            .and_then(|supervisor| supervisor.get("descendants_alive_after_exit_count"))
            .and_then(serde_json::Value::as_u64)
            .is_none_or(|count| count > 0)
}

#[cfg(test)]
#[path = "isolated_tests.rs"]
mod tests;
