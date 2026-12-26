# Writes a plan-only development cycle for `devcycle::tests`; the mutation comes
# from KAGIROI_BUILD_BROKER_TEST_PLAN_MUTATION.
import hashlib, json, os, sys, time
args = sys.argv[1:]
root = os.path.abspath(args[args.index("--artifact-dir") + 1])
mutation = os.environ.get("KAGIROI_BUILD_BROKER_TEST_PLAN_MUTATION", "valid-live")
generation = os.environ["KAGIROI_BUILD_BROKER_SOURCE_GENERATION"]
cycle_id = "plan-fixture-" + mutation
reason = "DEVELOPMENT_CYCLE_PLAN_ONLY"
required = mutation != "valid-host"
input_contract_cases = {
    "valid-mode0640-over1m": (0o640, 1024 * 1024 + 1),
    "valid-mode0644-over16m": (0o644, 16 * 1024 * 1024 + 1),
    "valid-plan-size-limit": (0o600, 64 * 1024 * 1024),
    "oversized-plan-input": (0o600, 64 * 1024 * 1024 + 1),
    "group-writable-plan-input": (0o660, None),
    "world-writable-plan-input": (0o606, None),
}
def write(relative, value):
    path = os.path.join(root, relative)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    payload = (json.dumps(value, sort_keys=True) + "\n").encode()
    metadata_case = (input_contract_cases.get(mutation)
                     if relative == "impact/autogenesis-impact-report.json" else None)
    if metadata_case is not None and metadata_case[1] is not None:
        assert len(payload) < metadata_case[1]
        payload += b" " * (metadata_case[1] - len(payload))
    with open(path, "wb") as handle:
        handle.write(payload)
    if metadata_case is not None:
        os.chmod(path, metadata_case[0])
    return {"path": path, "exists": True,
            "digest": "sha256:" + hashlib.sha256(open(path, "rb").read()).hexdigest()}
common = {"cycle_id": cycle_id, "source_generation": generation, "release_proof": False}
accepted = {"acceptance_eligible": True, "blocking_reason": "not_applicable",
            "release_proof": False, "role": "fast_path_structured_receipt"}
changed_path = "libraryOS/common/src/fixture.rs" if required else "xtask/src/fixture.rs"
preparation = {**accepted, "schema": "kagiroi.autogenesis.generation_preparation.v1",
               "base": "HEAD", "docs_changed": False, "changed_paths": [changed_path],
               "generator": "not_required", "pre_source_generation": generation,
               "post_source_generation": generation}
goal = {**accepted, "schema": "kagiroi.autogenesis.goal_current.v1",
        "source_generation": generation, "status": "done", "verdict": "pass", "blocked": False,
        "role": "goal_ssot_projection", "verdict_scope": "goal_projection", "error": None,
        "selection_policy": "explicit_active_execution_goal_pointer",
        "execution_goal_id_matches": True, "execution_goal_status_matches": True,
        "execution_goal_proof_posture_valid": True,
        "product_goal": {"goal_id": "product", "ssot_path": "docs/goal.md",
            "ssot_digest": "sha256:" + "a" * 64, "status": "active", "phase": "fixture",
            "primary_blocker": "not_applicable", "evidence_root": "out/review/fixture"},
        "execution_goal": {"goal_id": "execution", "ssot_path": "docs/goals/broker-feedback-test-v1.md",
            "source_of_truth": "docs/goals/broker-feedback-test-v1.md", "ssot_digest": "sha256:" + "b" * 64,
            "status": "active", "artifact_root": "out/reactor/fixture", "release_proof": False,
            "acceptance_eligible": False, "proof_posture_valid": True,
            "progress": {key: None for key in ("implementation", "local_runtime", "review_lineage", "governed_release", "cycle_health")},
            "local_acceptance": {key: None for key in ("schema", "cycle_id", "source_generation", "commit", "manifest_path", "manifest_sha256")}},
        "composite_ssot_digest": "sha256:" + "c" * 64}
goal["composite_ssot_digest"] = "sha256:" + hashlib.sha256(json.dumps({
    "product_goal_digest": goal["product_goal"]["ssot_digest"],
    "execution_goal_digest": goal["execution_goal"]["ssot_digest"],
}, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
impact = {**accepted, "schema": "kagiroi.autogenesis.impact_engine.v1", "base": "HEAD",
          "changed_paths_categorized": True, "changed_paths": [changed_path], "changed_path_count": 1,
          "classifications": [{"path": changed_path, "acceptance_eligible": True,
              "blocking_reason": "not_applicable", "requires_live": required,
              "scenario": "fixture-live", "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"}],
          "manifest": {"schema": "kagiroi.autogenesis.impact_manifest.v1",
              "acceptance_eligible": True, "blocking_reason": "not_applicable"},
          "diff_source": {"acceptance_eligible": True, "blocking_reason": "not_applicable",
              "source_generation_stable": True, "stable_source_generation": generation,
              "generation_before": generation, "generation_after": generation}}
orphan = {"schema": "kagiroi.autogenesis.orphan_target_resource_cleanup.v1", "release_proof": False,
          "acceptance_eligible": True, "apply_authorized": False, "resources": []}
cleanup = {**accepted, "schema": "kagiroi.autogenesis.artifact_lifecycle_closeout.v1", "cycle_id": cycle_id,
           "cycle_owned_ram_backing_survivors": 0, "newly_unclassified_resource_count": 0,
           "newly_unclassified_resources": [], "orphan_postcondition_met_within_deadline": True,
           "orphan_resource_state_stable": True, "orphan_postcondition_deadline_ms": 60000,
           "orphan_postcondition_observed_after_ms": 500, "orphan_zero_stability_window_ms": 500,
           "orphan_resource_state_first_digest": "sha256:" + "d" * 64,
           "orphan_resource_state_final_digest": "sha256:" + "d" * 64,
           "ownership_fenced_orphan_cleanup_applied": False, "global_cleanup_acceptance_eligible": True,
           "unknown_resource_gc_applied": False, "orphan_target_resource_cleanup": orphan}
foundations = {"generation": preparation, "goal": goal, "impact": impact, "cleanup": cleanup}
for name, value in foundations.items():
    if mutation == name + "-body-blocked":
        value.update(acceptance_eligible=False, blocking_reason="FIXTURE_BODY_BLOCKED", blocked=True)
    if mutation == name + "-body-schema":
        value["schema"] += ".wrong"
    if mutation == name + "-body-source":
        wrong = "sha256:" + "0" * 64
        if name == "generation": value["post_source_generation"] = wrong
        elif name == "impact": value["diff_source"]["stable_source_generation"] = wrong
        else: value["source_generation"] = wrong
if mutation == "cleanup-body-cycle": cleanup["cycle_id"] = "different-cycle"
if mutation == "cleanup-body-survivor":
    orphan["resources"] = [{"parent_cycle_id": cycle_id, "active_owner": False,
                            "retained_evidence": False, "exists_after": True}]
if mutation == "goal-body-result": goal["execution_goal_id_matches"] = False
if mutation == "impact-body-result": impact["manifest"]["acceptance_eligible"] = False
gate = {"schema": "kagiroi.autogenesis.gate_plan.v1", "source_generation": generation,
        "acceptance_eligible": True, "completion_acceptance_eligible": False,
        "blocking_reason": "not_applicable",
        "gate_count": 1, "gates": [{"gate_id": "fixture-local-gate"}],
        "release_proof": False, "run_invalidated": {"requested": False,
        "executed": False, "execution_required": False, "completion_status": "not_run", "all_passed": None}}
live = {**common, "schema": "kagiroi.autogenesis.development_cycle_live_requirements.v1",
        "required": required, "results": [], "completed_requirement_count": 0,
        "requirements": [{"scenario": "fixture-live", "evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1",
                          "changed_paths": [changed_path]}] if required else [],
        "required_requirement_count": 1 if required else 0,
        "acceptance_eligible": not required, "blocking_reason": reason if required else "not_applicable"}
review = {**common, "schema": "kagiroi.autogenesis.development_cycle_review_decision.v1",
          "decision": "plan_ready", "direct_merge": False, "acceptance_eligible": False,
          "blocking_reason": reason}
preflight = {**common, "schema": "kagiroi.autogenesis.development_cycle_preflight.v1",
             "required": False, "verdict": "planned" if required else "not_required",
             "acceptance_eligible": not required}
if mutation == "gate-executed": gate["run_invalidated"]["executed"] = True
if mutation == "live-executed": live["results"] = [{"acceptance_eligible": True}]
if mutation == "preflight-executed": preflight["required"] = True
phase_inputs = [
    ("generation_preparation", "generation-preparation.json", "passed", preparation),
    ("goal_current", "goal-current.json", "passed", goal),
    ("impact", "impact/autogenesis-impact-report.json", "passed", impact),
    ("preflight", "preflight/autogenesis-preflight.json", "planned" if required else "not_required", preflight),
    ("gate_plan", "gate-plan/autogenesis-gate-plan.json", "planned", gate),
    ("live", "live/development-cycle-live-requirements.json", "planned" if required else "not_required", live),
    ("cleanup", "artifact-lifecycle-closeout.json", "passed", cleanup),
    ("review_decision", "review-decision.json", "planned", review),
]
phases = [{"phase": name, "status": status, "release_proof": False,
           "acceptance_eligible": status in ("passed", "not_required"),
           "source_generation": generation,
           "source_generation_matches": True, "artifact": write(path, value)}
          for name, path, status, value in phase_inputs]
for name, index in [("generation", 0), ("goal", 1), ("impact", 2), ("cleanup", 6)]:
    if mutation == name + "-ref-swap":
        phases[index]["artifact"] = write("swapped-phase/" + name + ".json", foundations[name])
if mutation == "phase-source-mismatch": phases[6]["source_generation"] = "sha256:" + "0" * 64
slo = {**common, "schema": "kagiroi.autogenesis.development_cycle_slo.v1",
       "execution_metrics_applicable": False, "local_cycle_acceptance_eligible": False,
       "acceptance_eligible": False, "role": "diagnostic_fallback", "blocking_reason": reason,
       "terminal_to_process_exit": {"applicable": False}}
cycle = {**common, "schema": "kagiroi.autogenesis.development_cycle.v1",
         "base": "HEAD", "goal": "docs/goal.md",
         "final_source_generation": generation, "source_generation_stale": False,
         "broker_context": dict(zip(("action_id", "owner_episode_digest", "semantic_env_digest", "source_generation"),
              (os.environ[key] for key in ("KAGIROI_BUILD_BROKER_ACTION_ID", "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
               "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST", "KAGIROI_BUILD_BROKER_SOURCE_GENERATION")))),
         "plan_only": True, "status": "planned", "verdict": "diagnostic_planned", "blocked": False,
         "blocking_reason": reason, "acceptance_eligible": False, "functional_acceptance_eligible": False,
         "role": "diagnostic_fallback", "phases": phases,
         "structured_terminal_event": {"event": "DevelopmentCyclePlanned", "emitted_at_unix_ms": time.time_ns() // 1_000_000}}
if mutation == "failed-impact":
    cycle.update(status="blocked", verdict="blocked", blocked=True, blocking_reason="IMPACT_NOT_ACCEPTED")
    phases[2].update(status="blocked", acceptance_eligible=False)
if mutation == "proof-overclaim": cycle["functional_acceptance_eligible"] = True
if mutation == "source-mismatch": cycle["final_source_generation"] = "sha256:" + "0" * 64
refs = [write("development-cycle.json", cycle), write("development-cycle-slo.json", slo)]
write("artifact-hashes.json", {"schema": "kagiroi.autogenesis.artifact_hashes.v1",
      "artifacts": [{"name": os.path.basename(ref["path"]), "exists": True,
                     "sha256": ref["digest"][7:]} for ref in refs]})
