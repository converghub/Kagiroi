//! The development-cycle profile (#138 A02): its stand-in lane helper,
//! broker and cycle, and the lanes it creates, releases and retires.

use super::*;

/// Stand-in for the lane helper (`create` / `release` of a lane, with a
/// lease file). `xtask/fault` in the lane makes it misbehave; `sibling`
/// makes each operation wait at a rendezvous (so the test can start a
/// process in another lane meanwhile) and leave a child of its own.
const LANE_HELPER: &str = r#"import json, os, subprocess, sys, time
args = sys.argv[1:]
op, name, opts, i = args[0], args[1], {}, 2
while i < len(args):
    if args[i] == "--skip-compat-rootfs":
        i += 1
        continue
    opts[args[i]] = args[i + 1]
    i += 2
dest = os.path.join(opts["--root"], name)
env = {"PATH": "/usr/bin:/bin", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1",
       "GIT_AUTHOR_NAME": "lane", "GIT_AUTHOR_EMAIL": "lane@kagiroi.invalid",
       "GIT_COMMITTER_NAME": "lane", "GIT_COMMITTER_EMAIL": "lane@kagiroi.invalid"}
def git(*a):
    subprocess.run(["/usr/bin/git", *a], cwd=dest, check=True, capture_output=True, env=env)
# The lease where the runtime reads it (ParallelWorkspaceLeaseV1).
lease = os.path.join(dest, ".git", "kagiroi", "parallel-workspace-lease.json")
def lease_record(state, generation):
    now = int(time.time())
    return {"schema": "kagiroi.parallel_workspace_lease.v1", "contract": "ParallelWorkspaceLeaseV1",
            "name": name, "owner": opts["--owner"], "state": state,
            "lease_expires_at_unix": now + 6 * 3600, "generation": generation, "updated_at_unix": now,
            "reclaim_requires": "storage_lifecycle_plan_digest",
            "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
def rendezvous(op):
    if open(os.path.join(dest, "xtask", "fault")).read().strip() != "sibling":
        return
    sync = os.path.join(os.path.dirname(opts["--root"]), "sibling-sync")
    open(os.path.join(sync, op + "-started"), "w").close()
    deadline = time.time() + 120
    while not os.path.exists(os.path.join(sync, op + "-sibling")):
        if time.time() > deadline:
            sys.exit(70)
        time.sleep(0.05)
    child = subprocess.Popen(["/bin/sleep", "600"])
    open(os.path.join(sync, op + "-own.pid"), "w").write(str(child.pid))
if op == "create":
    os.makedirs(dest, mode=0o700)
    git("init", "-q", "--template=")
    git("fetch", "-q", "--no-tags", "--depth=1", "--", opts["--source"], opts["--ref"])
    git("checkout", "-q", "-b", "codex/" + name, opts["--ref"])
    fault = open(os.path.join(dest, "xtask", "fault")).read().strip()
    if fault == "tree":
        open(os.path.join(dest, "drift.txt"), "w").write("drift\n")
        git("add", "drift.txt")
        git("commit", "-q", "-m", "drift")
    os.makedirs(os.path.dirname(lease), mode=0o700)
    record = lease_record("active", 1)
    json.dump(record, open(lease, "w"))
    rendezvous("create")
    print(json.dumps({"complete": True, "workspace": dest, "source_commit": opts["--ref"],
                      "owner": opts["--owner"], "lease": record, "acceptance_eligible": False}))
else:
    record = json.load(open(lease))
    if record["owner"] != opts["--owner"]:
        print(json.dumps({"blocked": True, "blocking_reason": "workspace_lease_owner_mismatch"}))
        sys.exit(78)
    record = lease_record("released", record["generation"] + 1)
    json.dump(record, open(lease, "w"))
    rendezvous("release")
    print(json.dumps({"lease": record}))
"#;
/// Stand-in for the storage lifecycle's `task_lane_retire` (#148): `plan`
/// writes a plan for the one lane (kept when its lease is not released by
/// this owner) and prints its digest;
/// `apply` checks the digest and removes the lane. Its plans, results and
/// journals are those of the helper contract the runtime applies
/// (`partial_inventory.v2`, #160 E11a): a whole listing removed, then the
/// lane's identity skeleton (`tail_intent`, the root's `tail_step` through
/// its tombstone, `tail_done`).
const LANE_LIFECYCLE: &str = r#"import hashlib, json, os, shutil, sys
args = sys.argv[1:]
op, opts, evidence, i = args[0], {}, [], 1
while i < len(args):
    if args[i] == "--task-evidence":
        evidence.append(args[i + 1])
    else:
        opts[args[i]] = args[i + 1]
    i += 2
def dump(directory, name, value):
    os.makedirs(directory, mode=0o700)
    data = json.dumps(value, sort_keys=True).encode()
    open(os.path.join(directory, name), "wb").write(data)
    return hashlib.sha256(data).hexdigest()
if op == "plan":
    lane = opts["--task-lane"]
    lease = json.load(open(os.path.join(lane, ".git", "kagiroi", "parallel-workspace-lease.json")))
    keep = None
    if lease["state"] != "released":
        keep = "lease_active"
    elif lease["owner"] != opts["--task-owner"]:
        keep = "task_lane_owner_mismatch"
    records = [{"path": p, "sha256": hashlib.sha256(open(p, "rb").read()).hexdigest(),
                "bytes": os.stat(p).st_size} for p in evidence]
    actions = [] if keep else [{"action_id": "fixture-task-lane", "kind": "task_lane_retire", "path": lane, "bytes": 4096,
                                "evidence": records, "references": [{"path": "out/x", "state": "absent"}],
                                "task_lane_retire_contract": "partial_inventory.v2"}]
    plan = {"schema": "kagiroi.storage_lifecycle_plan.v1", "actions": actions,
            "keeps": [{"path": lane, "reason": keep}] if keep else []}
    digest = dump(opts["--artifact-dir"], "plan.json", plan)
    print("plan: %s\nplan_sha256: %s" % (os.path.join(opts["--artifact-dir"], "plan.json"), digest))
else:
    raw = open(opts["--plan"], "rb").read()
    if hashlib.sha256(raw).hexdigest() != opts["--plan-sha256"]:
        print(json.dumps({"blocked": True, "blocking_reason": "plan_sha256_mismatch"}))
        sys.exit(78)
    action = json.loads(raw)["actions"][0]
    shutil.rmtree(action["path"])
    result = {"schema": "kagiroi.storage_lifecycle_result.v1", "plan_sha256": opts["--plan-sha256"],
              "scope": opts["--source"], "kinds": ["task_lane_retire"], "selected": 1,
              "applied": 1, "kept": 0, "reclaimed_estimate_bytes": 4096, "deadline_reached": False,
              "budget_exhausted": False, "partial_effect_possible": False,
              "removed_entries": 2, "removed_allocated_bytes": 4096, "deferred_directories": 0,
              "lane_remaining": False, "tail": "done", "task_lane_retire_contract": "partial_inventory.v2",
              "effect_class": "local_storage_maintenance", "authorization_mode": "explicit_plan_sha256_and_kinds",
              "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
    dump(opts["--artifact-dir"], "result.json", result)
    with open(os.path.join(opts["--artifact-dir"], "journal.jsonl"), "w") as journal:
        journal.write(json.dumps({"schema": "kagiroi.storage_lifecycle_journal.v1", "phase": "intent",
                                  "action_id": action["action_id"], "kind": action["kind"], "path": action["path"]}) + "\n")
        # The whole listing, then the lane's identity skeleton (#160 E11a),
        # its root removed through its tombstone (§32.5).
        tomb = "." + os.path.basename(action["path"]) + ".retire-" + "d" * 32
        for record in ({"phase": "tail_intent",
                        "entries": [{"path": "", "type": "directory", "tombstone": tomb}]},
                       {"phase": "tail_step", "path": "", "tombstone": tomb},
                       {"phase": "tail_done"}, {"phase": "done"}):
            journal.write(json.dumps({**record, "action_id": action["action_id"]}) + "\n")
    print(json.dumps(result))
"#;
const LANE_BROKER_INSTALL: &str = r#"import os, shutil
os.makedirs("out/broker/bin", exist_ok=True)
shutil.copyfile("scripts/lane-broker.sh", "out/broker/bin/kagiroi-broker")
os.chmod("out/broker/bin/kagiroi-broker", 0o755)
"#;
/// Stand-in broker: a generation over the index and the status, a
/// "build" that installs the cycle's controller, and plain execution of a
/// flight. The real producer's RAM admission is tested by the broker.
const LANE_BROKER: &str = r#"#!/bin/sh
if [ "$1" = "--print-host-admission-contract" ]; then
  exec /bin/cat xtask/admission-contract.json
fi
if [ "$1" = "--print-source-generation" ]; then
  tree=$(/usr/bin/git write-tree) || exit 70
  status=$(/usr/bin/git status --porcelain=v1 --untracked-files=all | /usr/bin/shasum -a 256 | cut -c1-64)
  digest=$(printf '%s %s' "$tree" "$status" | /usr/bin/shasum -a 256 | cut -c1-64)
  printf '{"schema":"kagiroi.build_source_generation.v1","algorithm":"sha256","digest":"sha256:%s"}\n' "$digest"
  exit 0
fi
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
if [ "$*" = "cargo build --package kagiroi_dev_controller --bin kagiroi-dev-controller --profile controller" ]; then
  mkdir -p out/cargo/controller && cp xtask/cycle.py out/cargo/controller/kagiroi-dev-controller && chmod 755 out/cargo/controller/kagiroi-dev-controller
  exit 0
fi
case "$*" in
  *"--profile broker-entry"*)
    # The BrokerEntry producer flight (#195 A): the stand-in produces no
    # standard entry, so the lane keeps its installed one and publishes none.
    exit 1;;
esac
exec "$@"
"#;
/// Stand-in for `xtask dev --isolated-candidate-execution seatbelt-cargo`:
/// it writes a DevelopmentCycleV1-shaped record, a timing report and gate
/// verdicts as `xtask/cycle.json` says. It runs no gate; the isolated
/// lane itself is tested in the runtime's `isolated` tests.
const LANE_CYCLE: &str = r#"#!/usr/bin/python3 -I
import json, os, subprocess, sys
args = sys.argv[1:]
assert args[0] == "dev" and "--changed" in args and "--no-live" in args
assert args[args.index("--isolated-candidate-execution") + 1] == "seatbelt-cargo"
base, out = args[args.index("--base") + 1], args[args.index("--artifact-dir") + 1]
env = {"PATH": "/usr/bin:/bin", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
def run(*a):
    return subprocess.run(list(a), check=True, capture_output=True, text=True, env=env).stdout
generation = json.loads(run("out/broker/bin/kagiroi-broker", "--print-source-generation"))["digest"]
config = json.load(open("xtask/cycle.json"))
if config.get("mutate"):
    open("src/lib.rs", "a").write("// changed by the cycle\n")
executions = out + "/gate-plan/gate-executions"
os.makedirs(executions, exist_ok=True)
verdict = {"gate_id": "cargo-test-mathkit", "acceptance_eligible": True, "candidate_execution": "seatbelt_rust_cargo"}
path = executions + "/cargo-test-mathkit.json"
json.dump(verdict, open(path, "w"))
measurements = [{"gate_id": verdict["gate_id"], "acceptance_eligible": True, "execution_receipt": {"path": path}}]
json.dump({"measurements": measurements}, open(out + "/gate-plan/gate-timing-report.json", "w"))
# What the isolated gate lane prepared, as the base xtask records it: the
# GateLane record the test made from this tree's Cargo.lock, for the lane's
# index tree (the verified tree).
lane_record = config.get("lane_record", "prepared")
record = json.load(open("xtask/lane-record.json"))
record["tree"] = run("/usr/bin/git", "write-tree").strip()
if lane_record == "other-vendor":
    record["dependencies"]["vendor_sha256"] = "0" * 64
json.dump(record, open(executions + "/isolated-candidate-lane.json", "w"))
phases = [{"phase": name, "status": "passed", "blocking_reason": "not_applicable"} for name in
          ["generation_preparation", "goal_current", "impact", "gate_plan", "cleanup", "review_decision"]]
phases.append({"phase": "preflight", "status": "not_required", "blocking_reason": "not_applicable"})
phases.append({"phase": "live", "status": "not_required", "blocking_reason": "not_applicable"})
record = {"schema": "kagiroi.autogenesis.development_cycle.v1", "cycle_id": "stand-in-cycle", "base": base,
          "verdict": "diagnostic_only", "status": "done",
          "blocking_reason": "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF",
          "source_generation": generation, "final_source_generation": generation, "phases": phases,
          "acceptance_eligible": False, "release_proof": False}
# Everything passed but the OS boot check, which `--no-live` leaves out.
if config.get("boot"):
    for phase in phases:
        if phase["phase"] == "live":
            phase.update(status="typed_blocked", blocking_reason="LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED")
        elif phase["phase"] == "review_decision":
            phase.update(status="blocked", blocking_reason="DEVELOPMENT_CYCLE_PHASES_NOT_ACCEPTED")
    record.update(verdict="blocked", status="blocked", blocking_reason="LIVE_REQUIRED_BUT_NOT_ACCEPTED")
json.dump(record, open(out + "/development-cycle.json", "w"))
# The broker's record of the flight's end, written after the cycle's exit; it
# passes the cycle's own reason on, or says what else was wrong.
if "flight" in config:
    json.dump({"schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
               "cycle_id": record["cycle_id"], "source_generation": generation, "plan_only": False,
               "wrapper_exit_code": 1, "child_blocking_reason": record["blocking_reason"],
               "child_blocking_reason_preserved": True, "blocking_reason": record["blocking_reason"],
               "failures": config["flight"]},
              open(out + "/broker-process-exit-observation.json", "w"))
sys.exit(config.get("exit", 0))
"#;
const CYCLE_OK: &str = "{}\n";

/// The world's crate plus stand-ins for Kagiroi's lane helper, broker
/// installer and cycle xtask. They are not Kagiroi's tools; they let the
/// development-cycle profile's own steps run for real (lane creation and
/// release, the sealed build command, the diff applied to the lane, the
/// tree, status and generation checks, the cycle record and gate verdict
/// checks, the tree check after the cycle).
fn canonical_repo(
    world: &World,
    root: &Path,
    name: &str,
    cycle: &str,
    fault: &str,
) -> (PathBuf, String) {
    let fixdep_entry = format!(
        "source = \"{CRATES_IO}\"\nchecksum = \"{}\"\n",
        sha256(&world.crate_bytes)
    );
    let lib = fs::read_to_string(world.repository.join("src/lib.rs")).unwrap();
    let (repository, _) = make_repo(
        root,
        name,
        MANIFEST,
        &lockfile(&[("fixdep", "0.1.0", &fixdep_entry)], &["fixdep"]),
        &lib,
    );
    // The record the production isolated gate lane makes from this tree's
    // Cargo.lock; the stand-in cycle writes it where the base xtask writes
    // its own. The lane only opens an area the Task runtime published
    // under its reservation (#195 review), so a Task of the world's
    // repository (the same package set) publishes it first.
    let areas = kagiroi_task_runtime::isolated::dependency_areas(&world.home);
    run(
        world,
        "publish-area",
        "PLAIN publish the shared dependency area",
    );
    let gate_lane = kagiroi_task_runtime::isolated::GateLane::prepare(
        &repository,
        &root.join(format!("{name}-gate-lane")),
        &areas,
    )
    .unwrap();
    assert_eq!(gate_lane.record["dependencies"]["outcome"], "prepared");
    fs::create_dir_all(repository.join("xtask")).unwrap();
    fs::write(
        repository.join("xtask/lane-record.json"),
        serde_json::to_vec(&gate_lane.record).unwrap(),
    )
    .unwrap();
    let contract =
        serde_json::to_string(&kagiroi_broker::host_admission::entry_contract()).unwrap();
    let files = [
        ("scripts/kagiroi_parallel_workspace.py", LANE_HELPER),
        ("scripts/kagiroi_storage_lifecycle.py", LANE_LIFECYCLE),
        ("scripts/kagiroi_broker_install.py", LANE_BROKER_INSTALL),
        ("scripts/lane-broker.sh", LANE_BROKER),
        // What the runtime requires of a source that can plan its
        // cycle (`canonical::planner_available`).
        (
            "tools/kagiroi_dev_controller/Cargo.toml",
            "[package]\nname = \"kagiroi_dev_controller\"\n",
        ),
        ("crates/autogenesis_core/src/gate_plan.rs", "\n"),
        ("crates/autogenesis_core/src/gate_executor.rs", "\n"),
        // The runtime supervises the lane's broker install under the
        // common admission root with the lane's own broker policy
        // (`canonical_admission::install_broker`): the repository's.
        (
            "xtask/support/broker-policy.v1.json",
            include_str!("../../../../xtask/support/broker-policy.v1.json"),
        ),
        (
            "xtask/support/broker-policy.v1.schema.json",
            include_str!("../../../../xtask/support/broker-policy.v1.schema.json"),
        ),
        ("xtask/cycle.py", LANE_CYCLE),
        // What the stand-in broker answers for its entry contract: the
        // runtime's own (`host_admission::entry_contract`).
        ("xtask/admission-contract.json", contract.as_str()),
        // The lane's toolchain, which the BrokerEntry placement observes
        // through the Rustup proxy (the world's `.rustup` has `stable`).
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"stable\"\n"),
        ("xtask/cycle.json", cycle),
        ("xtask/fault", fault),
        (
            "docs/reference/traceability/autogenesis-impact-manifest.json",
            "{}\n",
        ),
        (".gitignore", "/target\n/out\n"),
    ];
    for (path, content) in files {
        let path = repository.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    git(&repository, &["add", "-A"]);
    git(&repository, &["commit", "-q", "-m", "canonical stand-ins"]);
    let commit = git(&repository, &["rev-parse", "HEAD"]);
    (repository, commit)
}

fn canonical_request(repository: &Path, commit: &str, id: &str) -> CreateTaskRequestV1 {
    let mut request = request(repository, commit, id, "Add a double function with a test.");
    request.work = TaskWorkV1::Agent {
        adapter: AgentAdapterV1::CodexCli,
        profile: VerificationProfileV1::KagiroiDevelopmentCycle,
        path_scope: vec!["src".into()],
        model: Some(pinned()),
    };
    request.budget.max_steps = 64;
    request
}

fn submit_canonical(world: &World, repository: &Path, commit: &str, id: &str) -> String {
    let request = canonical_request(repository, commit, id);
    world.store.submit(request).unwrap().task_id
}

fn canonical_config(world: &World, lanes: &Path) -> runner::RunnerConfig {
    runner::RunnerConfig {
        task_lanes_root: Some(lanes.to_path_buf()),
        storage: tiny_budget(),
        failed_retention: keep_failures(),
        // #195: the host ledger under this world's HOME, which refuses a
        // runner under another policy. The stages are small enough for any
        // development host.
        host_ram: kagiroi_task_runtime::host_ram::HostRamConfig {
            xtask_producer_build_bytes: 2 << 30,
            development_cycle_bytes: 6 << 30,
            ..Default::default()
        },
        // #195 A: the lane's toolchain is observed (BrokerEntry
        // placement) through the account's Rustup proxy.
        lane_cargo_bin: Some(world.cargo_bin.clone()),
        ..Default::default()
    }
}

/// The directory the world was built in, and the Task lanes' root in it.
fn roots(world: &World) -> (&Path, PathBuf) {
    let root = world.home.parent().unwrap();
    let lanes = root.join("lanes");
    if !lanes.exists() {
        fs::create_dir(&lanes).unwrap();
        fs::set_permissions(&lanes, fs::Permissions::from_mode(0o700)).unwrap();
    }
    (root, lanes)
}

fn lane_dir(lanes: &Path, task: &TaskSnapshotV1) -> PathBuf {
    lanes.join(format!("t-{}", &task.task_id[5..25]))
}

/// #138 A02: the canonical DevelopmentCycleV1 of the change, by the xtask
/// built (and sealed) from the base in a Task-owned lane; the xtask, the
/// lane's tree and generation, the cycle record, every gate verdict and
/// the reflected tree are bound to the one Task.
pub(crate) fn canonical_cycle_reaches_review_and_a_branch(world: &World) {
    let (root, lanes) = roots(world);
    let (repository, _) = canonical_repo(world, root, "repo-canonical", CYCLE_OK, "none");
    // This successful end-to-end scenario uses the production lane helper
    // and storage lifecycle, including their lease, source, broker, cold
    // store and apply-time guards. Only the agent/build/cycle are stand-ins.
    for (name, code) in [
        (
            "kagiroi_parallel_workspace.py",
            include_str!("../../../../scripts/kagiroi_parallel_workspace.py"),
        ),
        (
            "kagiroi_storage_lifecycle.py",
            include_str!("../../../../scripts/kagiroi_storage_lifecycle.py"),
        ),
    ] {
        fs::write(repository.join("scripts").join(name), code).unwrap();
    }
    fs::write(
        repository.join(".gitignore"),
        "/target\n/out\n__pycache__/\n",
    )
    .unwrap();
    git(&repository, &["add", "-A"]);
    git(
        &repository,
        &["commit", "-q", "-m", "production lane retirement helpers"],
    );
    let commit = git(&repository, &["rev-parse", "HEAD"]);
    let task_id = submit_canonical(world, &repository, &commit, "canonical-ok");
    let config = canonical_config(world, &lanes);
    let task = runner::run_task_with(&world.store, &task_id, &config).unwrap();
    assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
    let steps = started(&task);
    // The lane's broker is placed and admitted before the controller is
    // built from the base; the recorded diff is applied only after that, and
    // the lane is checked again after the cycle, before it is retired.
    assert_order(
        &steps,
        &[
            "change-diff",
            "candidate-snapshot",
            "lane-create",
            "lane-broker-admission",
            "lane-broker",
            "lane-admission-contract",
            "controller-build",
            "lane-apply",
            "lane-tree",
            "lane-generation",
            "cycle",
            "cycle-record",
            "verify-dependencies",
            "lane-after-tree",
            "lane-after-status",
            "lane-release",
            "lane-retire-plan",
            "lane-retire",
            "lane-retire-record",
            "review-diff",
        ],
    );
    assert!(!steps.iter().any(|s| s == "verify"), "{steps:?}");
    // #148 W2a: the gates' dependency area is the gate lane's own, checked
    // against this Task's preparation and the verified tree.
    let reviewed = review(&task).clone();
    let checked = receipt(&task, "verify-dependencies");
    assert_eq!(checked["outcome"], "matched", "{checked:#}");
    assert_eq!(
        checked["vendor_sha256"],
        receipt(&task, "dependencies")["vendor_sha256"]
    );
    assert_eq!(checked["tree"], reviewed["verified_git_tree"]);
    // #239 P3: the snapshot is recorded, never offered as a workspace.
    assert!(reviewed.get("workspace").is_none(), "{reviewed:#}");
    let snapshot = &reviewed["candidate_snapshot"];
    assert_eq!(snapshot["verified_git_tree"], reviewed["verified_git_tree"]);
    assert_eq!(snapshot["tree_sha256"], reviewed["verified_tree_sha256"]);
    let verification = &reviewed["verification"];
    assert_eq!(
        verification["scope"],
        "development_cycle_v1_isolated_candidate_execution"
    );
    for tree in [
        &verification["lane"]["git_tree"],
        &verification["reflected_tree"],
    ] {
        assert_eq!(tree, &reviewed["verified_git_tree"], "{verification:#}");
    }
    assert_eq!(
        verification["lane"]["source_generation"],
        verification["cycle"]["source_generation"]
    );
    assert_eq!(
        verification["xtask"]["binary_sha256"],
        format!("sha256:{}", sha256(LANE_CYCLE.as_bytes()))
    );
    assert_eq!(verification["xtask"]["built_from_commit"], commit);
    assert_eq!(verification["cycle"]["verdict"], "diagnostic_only");
    assert_eq!(
        verification["gates"][0]["candidate_execution"],
        "seatbelt_rust_cargo"
    );
    // The cycle's record, gate verdicts and timing report are Task
    // artifacts; the reviewer approves them with the diff.
    for name in [
        "development-cycle.json",
        "gate-cargo-test-mathkit.verdict.json",
        "gate-timing-report.json",
    ] {
        runner::read_artifact(&world.store, &task_id, name).unwrap();
    }
    assert!(
        reviewed["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "gate-timing-report.json"),
        "{reviewed:#}"
    );
    // Nothing is left in the host RAM ledger, and every lane command ran
    // under the process-tree supervisor.
    let ledger: Value = serde_json::from_slice(
        &fs::read(world.home.join(".kagiroi/host-ram/ledger.v1.json")).unwrap(),
    )
    .unwrap();
    for held in [
        "entries",
        "waiters",
        "managed_roots",
        "managed_waiters",
        "child_grants",
    ] {
        assert_eq!(ledger[held], serde_json::json!([]), "{held}: {ledger:#}");
    }
    for step in ["lane-create", "controller-build", "cycle", "lane-retire"] {
        assert_eq!(
            receipt(&task, step)["execution_domain"],
            "host-process-tree-supervised-diagnostic",
            "{step}"
        );
    }
    // #148 stage 1b: the released lane is retired by the source's storage
    // lifecycle, by a plan that is a Task artifact.
    let lane = &verification["lane"];
    assert_eq!(lane["lease"], "released");
    assert_eq!(lane["retire"]["status"], "retired", "{lane:#}");
    let plan = runner::read_artifact(&world.store, &task_id, "lane-retire-plan.json").unwrap();
    assert_eq!(
        sha256(&plan),
        lane["retire"]["plan_sha256"].as_str().unwrap()
    );
    assert!(!lane_dir(&lanes, &task).exists());
    assert!(kagiroi_task_runtime::closeout::present(&world.state.join(&task_id)).is_empty());
    assert_source_untouched(&repository, &commit);

    approve_and_reflect(world, &task, &commit, "kagiroi/canonical");
    assert_eq!(
        git(
            &repository,
            &["rev-parse", "refs/heads/kagiroi/canonical^{tree}"]
        ),
        reviewed["verified_git_tree"].as_str().unwrap()
    );
}

/// A flight the broker refused, or a lane or record that does not match the
/// Task, stops it with a typed reason and no review, and the lane is released.
pub(crate) fn canonical_cycle_stops_with_typed_reasons(world: &World) {
    let (root, lanes) = roots(world);
    for (name, cycle, fault, reason) in [
        // The cycle wrote a tracked file: the working tree is no longer the index.
        (
            "mutate",
            r#"{"mutate":true}"#,
            "none",
            "lane-after_working_tree_differs_from_index",
        ),
        // The broker refused the flight after the xtask wrote a passing record.
        (
            "broker-refused",
            r#"{"exit":78}"#,
            "none",
            "development_cycle_broker_refused:78",
        ),
        (
            "tree",
            CYCLE_OK,
            "tree",
            "lane_tree_differs_from_verified_tree",
        ),
        // #148 W2a: the gate lane's record of what it prepared is the
        // binding of the gates' dependencies to this Task.
        (
            "lane-vendor",
            r#"{"lane_record":"other-vendor"}"#,
            "none",
            "canonical_gate_lane_dependency_area_differs",
        ),
        // Only the OS boot check is missing: an agent Task stops as before,
        // once the lane has been checked like any other cycle's.
        (
            "boot-check",
            r#"{"boot":true,"exit":78,"flight":["DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO","DEVELOPMENT_CYCLE_NOT_ACCEPTED"]}"#,
            "none",
            "development_cycle_blocked:LIVE_REQUIRED_BUT_NOT_ACCEPTED",
        ),
        (
            "boot-check-mutate",
            r#"{"boot":true,"exit":78,"flight":["DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO"],"mutate":true}"#,
            "none",
            "lane-after_working_tree_differs_from_index",
        ),
        (
            "boot-check-refused",
            r#"{"boot":true,"exit":78,"flight":["DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO","DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID"]}"#,
            "none",
            "development_cycle_broker_refused:78",
        ),
    ] {
        let (repository, commit) =
            canonical_repo(world, root, &format!("repo-canonical-{name}"), cycle, fault);
        let id = format!("canonical-{name}");
        let task_id = submit_canonical(world, &repository, &commit, &id);
        let config = canonical_config(world, &lanes);
        let task = runner::run_task_with(&world.store, &task_id, &config).unwrap();
        failed_with(&task, reason);
        assert!(
            !task
                .events
                .iter()
                .any(|e| matches!(e.payload, TaskEventV1::ApprovalRequested { .. })),
            "{name}"
        );
        let lease = lane_dir(&lanes, &task).join(".git/kagiroi/parallel-workspace-lease.json");
        let lease: Value = serde_json::from_slice(&fs::read(lease).unwrap()).unwrap();
        assert_eq!(lease["state"], "released", "{name}");
        assert_source_untouched(&repository, &commit);
    }
    // A change to the cycle's own inputs is not judged by it: no lane exists.
    let (repository, commit) = canonical_repo(
        world,
        root,
        "repo-canonical-planner-input",
        CYCLE_OK,
        "none",
    );
    let mut request = canonical_request(&repository, &commit, "canonical-planner-input");
    request.intent = "PLANNER change".into();
    let TaskWorkV1::Agent { path_scope, .. } = &mut request.work else {
        unreachable!()
    };
    path_scope.push("xtask".into());
    let task_id = world.store.submit(request).unwrap().task_id;
    let config = canonical_config(world, &lanes);
    let task = runner::run_task_with(&world.store, &task_id, &config).unwrap();
    failed_with(&task, "canonical_planner_input_changed:xtask/gates.json");
    assert!(!lane_dir(&lanes, &task).exists());
}

/// #144 re-review: a lane helper's tree is scanned only in what its Task
/// owns. A process of another lane that starts while the helper creates or
/// releases this Task's lane is left alone; the helper's own leftover
/// child is stopped.
pub(crate) fn canonical_lane_helper_spares_other_lanes(world: &World) {
    let (root, lanes) = roots(world);
    let sync = root.join("sibling-sync");
    fs::create_dir_all(&sync).unwrap();
    let other = lanes.join("other-lane");
    fs::create_dir_all(&other).unwrap();
    let (repository, commit) =
        canonical_repo(world, root, "repo-canonical-sibling", CYCLE_OK, "sibling");
    let task_id = submit_canonical(world, &repository, &commit, "canonical-sibling");
    let config = canonical_config(world, &lanes);
    let mut siblings = Vec::new();
    let task = std::thread::scope(|scope| {
        let running = scope.spawn(|| runner::run_task_with(&world.store, &task_id, &config));
        for op in ["create", "release"] {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            while !sync.join(format!("{op}-started")).exists() {
                assert!(
                    std::time::Instant::now() < deadline && !running.is_finished(),
                    "{op}: the helper never reached the rendezvous"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            siblings.push(
                Command::new("/bin/sleep")
                    .arg("600")
                    .current_dir(&other)
                    .spawn()
                    .unwrap(),
            );
            fs::write(sync.join(format!("{op}-sibling")), "").unwrap();
        }
        running.join().unwrap().unwrap()
    });
    let alive: Vec<bool> = siblings
        .iter_mut()
        .map(|child| child.try_wait().unwrap().is_none())
        .collect();
    for child in &mut siblings {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
    assert_eq!(alive, [true, true], "another lane's process was stopped");
    for op in ["create", "release"] {
        assert_gone(
            &sync.join(format!("{op}-own.pid")),
            "the lane helper's own child",
        );
    }
    assert!(!lane_dir(&lanes, &task).exists());
    assert_source_untouched(&repository, &commit);
}
