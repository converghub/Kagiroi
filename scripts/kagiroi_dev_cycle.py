#!/usr/bin/env python3
"""Prepare both broker-bound Cargo captures and run the canonical development cycle."""
import argparse
from contextlib import contextmanager
import difflib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BROKER = "out/broker/bin/kagiroi-broker"
AREA = Path("out/review/boundary-policy-v2")
# xtask's CARGO_PIN_CANDIDATE_PUBLICATION_V1: the pin candidate's owner
# publishes its record here as well as on its stdout.
PIN_CANDIDATE = AREA / "cargo-pin-candidate.json"
POLICY = Path("xtask/support/boundary-policy")
# This one owner runs the full host gate plan, then provisions and closes its
# live target. Each child gate and the guest retain their own shorter deadlines.
LIVE_CYCLE_TIMEOUT_SECS = 7200
# The display of the sealed Dawn graphics workload: the default display
# (libos_common's DisplaySize::DEFAULT). Its image is built for this size and
# xtask and the broker refuse to seal or capture any other one.
SEALED_GRAPHICS_DISPLAY = (1280, 720)


def flight(scope, timeout, command, options=(), **kwargs):
    return subprocess.run([BROKER, "--scope", scope, "--execution-class",
                           "authority-free-local-diagnostic", "--timeout-secs", str(timeout),
                           *options, "--", *command], check=True, **kwargs)


INVALID_GENERATION = ("broker の答えを読み取れません。python3 dev.py setup で導入し直してください\n"
                      "invalid source generation from broker; install it again")


class SourceGenerationError(ValueError):
    """An unusable broker response stops the cycle before captures are published."""

    def __init__(self, message, returncode=78):
        super().__init__(message)
        self.returncode = returncode


def source(repo=None):
    try:
        output = subprocess.check_output(
            [BROKER, "--print-source-generation"], cwd=repo,
            stdin=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )
    except FileNotFoundError as error:
        if repo is not None and not Path(repo).is_dir():
            raise
        raise SourceGenerationError(
            f"この場所には broker がまだありません。python3 dev.py setup か {INSTALL} で導入できます\n"
            "this checkout has no broker; either command installs it") from error
    except subprocess.CalledProcessError as error:
        message = broker_refusal(repo or Path.cwd(), error)
        raise SourceGenerationError(message, error.returncode) from error

    try:
        digest = json.loads(output)["digest"]
    except (KeyError, TypeError, ValueError) as error:
        raise SourceGenerationError(INVALID_GENERATION) from error
    if not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise SourceGenerationError(INVALID_GENERATION)
    return digest


def capture(scope, stem, arguments, archive):
    # The broker publishes its own captured JSON and immutable payload. Only
    # publish the locator log after success, preserving the previous locator.
    logfile = AREA / (stem + "-broker.log")
    if logfile.exists():
        (archive / (stem + "-previous.log")).write_bytes(logfile.read_bytes())
    new = archive / (stem + ".log")
    with new.open("xb") as out:
        flight(scope, 600, ["cargo", "metadata", *arguments, "--locked", "--offline", "--format-version", "1"],
               ["--capture-stdout", str(AREA / (stem + ".json"))], stdout=out, stderr=subprocess.STDOUT)
    os.replace(new, logfile)


def pin_candidates(text):
    candidates = []
    for line in text.splitlines():
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if isinstance(record, dict) and record.get("schema") == "kagiroi.cargo_pin_candidate.v1":
            candidates.append(record)
    return candidates


def repin(generation, *, check_only=False):
    output = flight("cargo-pin-candidate", 900, ["cargo", "run", "--package", "xtask", "--",
                    "check", "cargo-pin-candidate"], stdout=subprocess.PIPE, text=True).stdout
    candidates = pin_candidates(output)
    if not candidates:
        # A flight that joins a completed owner of this same action (the
        # check-pins of an earlier check at this source generation) prints
        # only the broker's evidence line. That owner also published its
        # record; it is checked below exactly like a printed one.
        try:
            candidates = pin_candidates(PIN_CANDIDATE.read_text())
        except OSError:
            pass
    if len(candidates) != 1 or source() != generation:
        raise ValueError("missing unique current-generation Cargo pin candidate")
    record = candidates[0]
    if record["source_generation"] != generation or record["cargo_metadata"] != hashlib.sha256(record["inventory"].encode()).hexdigest():
        raise ValueError("candidate identity mismatch")
    resolved = POLICY / "kernel_cargo_resolved_authority_v2.txt"
    counts = POLICY / "kernel_linux_policy_backflow_counts.txt"
    old = counts.read_text()
    keys = [line for line in old.splitlines() if line.startswith("cargo_metadata|")]
    if len(keys) != 1:
        raise ValueError("expected one cargo_metadata baseline")
    # One patch checks both preimages and preserves every other policy row.
    patch = []
    for path, updated in [(resolved, record["inventory"]), (counts,old.replace(keys[0]+"\n","cargo_metadata|"+record["cargo_metadata"]+"\n"))]:
        patch.extend(difflib.unified_diff(path.read_text().splitlines(True),updated.splitlines(True),
                                         fromfile="a/"+str(path),tofile="b/"+str(path)))
    if patch and check_only:
        raise ValueError("Cargo target inventory changed: run python3 -I -S scripts/kagiroi_dev_cycle.py repin")
    if patch:
        subprocess.run(["git","apply","--whitespace=error","-"],input="".join(patch),text=True,check=True)
    print("Cargo pins updated" if patch else "Cargo pins already current")



def git(repo, *argv):
    return subprocess.check_output(["git", "-C", str(repo), *argv], text=True).strip()


def revision(repo, ref):
    return git(repo, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}")


def checked_head(repo):
    if git(repo, "--no-optional-locks", "status", "--porcelain", "--untracked-files=all"):
        raise ValueError(f"merge verification requires a clean checkout: {repo}")
    return revision(repo, "HEAD")


MANIFEST = "docs/reference/traceability/autogenesis-impact-manifest.json"


def explain(report, area):
    """Why a staged verification did not pass, in the words of its own
    report: what blocked the plan, which changed paths the impact manifest
    does not know, and which gates failed with where their records are."""
    lines = []
    for key in ("blocking_reason", "completion_blocking_reason"):
        reason = report.get(key)
        if isinstance(reason, str) and reason != "not_applicable":
            lines.append(f"{key}: {reason}")
    unknown = [item for item in report.get("changed_path_mapping") or []
               if isinstance(item, dict) and item.get("blocking_reason") not in (None, "not_applicable")]
    for item in unknown[:20]:
        lines.append(f"path not accepted: {item.get('path')} ({item.get('blocking_reason')})")
    if len(unknown) > 20:
        lines.append(f"... and {len(unknown) - 20} more paths")
    if any(item.get("blocking_reason") == "IMPACT_MANIFEST_STALE_PATH_ROOT" for item in unknown):
        lines.append(f"no gate ran: give each such path a rule in {MANIFEST} (a new test script also"
                     " joins its host gate's list), then run the check again")
    try:
        timing = json.loads((area / "gate-timing-report.json").read_bytes())
        measurements = timing.get("measurements") or []
    except (OSError, ValueError, AttributeError):
        measurements = []
    for measured in measurements:
        if isinstance(measured, dict) and measured.get("status_success") is False:
            receipt = (measured.get("execution_receipt") or {}).get("path", "no record")
            command = str(measured.get("command"))
            lines.append(f"gate failed: {measured.get('gate_id')}: {command}")
            lines.append(f"  record: {receipt}")
            # A host gate says what its validator rejected in its own artifact.
            words = command.split()
            if "--gate-id" in words[:-1]:
                name = words[words.index("--gate-id") + 1]
                try:
                    artifact = json.loads((area / "host-gates" / f"host-gate-{name}.json").read_bytes())
                    detail = artifact.get("validator_error")
                except (OSError, ValueError, AttributeError):
                    detail = None
                if isinstance(detail, str) and detail.strip():
                    lines.extend("  " + line for line in detail.strip().splitlines()[:20])
    return "".join("\n  " + line for line in lines)


# A change under these roots is a Kernel / ABI change (Gate Matrix): its
# boundary check also runs in the fixed VM.
BOUNDARY_ROOTS = ("kernel/", "abi/")
# The launcher of that VM and the Swift package it starts. No other check runs
# them, so a change to either must go through the VM itself.
BOUNDARY_VM_ROOTS = ("tools/mac_vz_execution_domain/",
                     "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh")


def is_document(path):
    """A document (Markdown): the boundary checker reads it as text, which
    reads the same on the host and in the fixed VM, so a document alone gives
    the VM run nothing to add to the host run."""
    return path.endswith(".md")


def contained_boundary_reason(stage, report):
    """Why this verification also runs the boundary check in the fixed VM, or
    None. The plan's own boundary-policy gate runs the same checker over the
    same committed source on the host in every merge. The VM run adds the
    contained Linux execution of it; it is kept for the changes that can make
    the two differ or that the Gate Matrix names: the exhaustive set, a change
    the impact inventory routes to the boundary policy (its checker, its
    pinned inputs, the Cargo resolution) other than a document, a change to
    the VM's own launcher or controller, and a Kernel / ABI change."""
    if stage == "exhaustive":
        return "exhaustive"
    for gate in report["gates"]:
        routed = sorted(path for path in set(gate.get("changed_paths") or ()) - {"full-cycle"}
                        if not is_document(path))
        if gate["gate_id"] == "boundary-policy" and routed:
            return "boundary policy input changed: " + routed[0]
    for item in report.get("changed_path_mapping") or ():
        path = item.get("path", "") if isinstance(item, dict) else ""
        if path.startswith(BOUNDARY_ROOTS):
            return "kernel or ABI changed: " + path
        if path.startswith(BOUNDARY_VM_ROOTS):
            return "boundary VM changed: " + path
    return None


SWIFT_SCRATCH = "out/swiftpm/containerization-controller-v1"
# The fixed VM inputs the contained entry requires in the checkout, with the
# argument that makes the Swift input tool materialize each (Contained
# boundary-policy in docs/ops/runbooks/workflow-gates.md).
BOUNDARY_VM_INPUTS = (
    ("boundary-policy-boot-input", "out/run/containerization-boot-input-materialization-v1", ()),
    ("boundary-policy-builder-input", "out/run/containerization-boundary-policy-builder-input-v1",
     ("--boundary-policy-builder-input",)),
)


def contained_boundary_check(repo):
    repo = Path(repo).resolve()
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import kagiroi_parallel_workspace as workspace
    for path in workspace.seed_boundary_vm_inputs(repo):
        print(f"作成元からコピーした VM 用ファイル  {path}", flush=True)
    print("境界検査用の VM コントローラーを準備します", flush=True)
    package = ["--package-path", "tools/mac_vz_execution_domain/containerization_controller",
               "--scratch-path", SWIFT_SCRATCH]
    offline = ["--disable-automatic-resolution", "--build-system", "swiftbuild"]
    flight("boundary-policy-swift-producer", 1800,
           ["/usr/bin/swift", "build", *package, "--build-tests", *offline], cwd=repo)
    flight("boundary-policy-swift-tests", 900,
           ["/usr/bin/swift", "test", *package, "--skip-build", *offline], cwd=repo)
    # A lane may have been created without a fixed input. Without it the
    # contained entry refuses before it starts
    # (boundary_policy_prepared_input_unavailable), after every gate has
    # already passed. An input that exists is left as it is: the entry
    # verifies it.
    tool = repo / SWIFT_SCRATCH / "out/Products/Debug/kagiroi-containerization-boot-input-diagnostic"
    for scope, relative, selector in BOUNDARY_VM_INPUTS:
        if not os.path.lexists(repo / relative):
            print(f"VM に渡す起動ファイルを作成します {relative}", flush=True)
            flight(scope, 1800, [str(tool), *selector, str(repo / relative)], cwd=repo)
    generation = source(repo).removeprefix("sha256:")
    if len(generation) != 64 or any(c not in "0123456789abcdef" for c in generation):
        raise ValueError("boundary policy source generation invalid")
    workload = repo / "out/run" / ("boundary_policy-workload-input-v1-" + generation)
    # The contained entry verifies this receipt and every workload input. The
    # receipt only selects whether preparation is necessary, never a VM verdict.
    if not os.path.lexists(workload / "producer.json"):
        flight("boundary-policy-workload-producer", 1800,
               ["cargo", "run", "--package", "xtask", "--", "boundary-policy-prepare"], cwd=repo)
    # Every lane on this Mac shares this slot. Its admission wait and the
    # running workload's broker deadline are measured independently.
    subprocess.run([sys.executable, "-I", "-S", "scripts/kagiroi_guest_slot.py", "--verification", "--wait-secs", "7200", "--",
                    "--scope", "boundary-policy", "--execution-class", "descendant-contained",
                    "--timeout-secs", "1800", "--", "cargo", "run", "--package", "xtask",
                    "--", "check", "boundary-policy"], cwd=repo, check=True)


def development_inputs(repo, base):
    """Select the planning executable and detect target-set changes in one diff.

    Both executables compute the authoritative impact from scratch. Restrict
    the small one to trees whose samples run locally. In particular the Mac
    execution-domain checker and the standalone AGENTS.md boundary check
    need the full xtask worker. Unknown roots take that route too.
    """
    def paths(*argv):
        raw = subprocess.check_output(["git", "-C", str(repo), *argv])
        return [os.fsdecode(p) for p in raw.split(b"\0") if p]

    # --no-renames makes every status take exactly one path. Renames change
    # Cargo's implicit test targets just like a deletion and an addition.
    fields = paths("diff", "--no-renames", "--name-status", "-z", base, "--")
    if len(fields) % 2:
        raise ValueError("incomplete development diff")
    changes = list(zip(fields[::2], fields[1::2]))
    changes.extend(("A", p) for p in paths("ls-files", "--others", "--exclude-standard", "-z"))
    small = all(name.startswith(("kernel/", "abi/", "apps/", "libraryOS/", "crates/", "xtask/",
                                 "docs/", "tools/kagiroi_broker/", "tools/kagiroi_dev_controller/"))
                # The controller shares the Python suite runner. The bootstrap
                # contract also selects the full boundary-policy worker.
                or (name.startswith(("tools/external_ai_probe/", "tools/kagiroi_resident_client/",
                                     "tools/kagiroi_resident_relay/")) and name.endswith(".py"))
                or name in {"scripts/wine/kagiroi-arm64.patch", "scripts/wine/processprng.c"}
                or (name.startswith("scripts/") and name.endswith(".py")
                    and name != "scripts/tests/host_bootstrap_contract_test.py")
                for _, name in changes)
    for status, name in changes:
        if status not in ("A", "D", "T"):
            continue
        path = Path(name)
        if path.suffix != ".rs":
            continue
        for target in ([path, path.parent] if path.name == "main.rs" else [path]):
            if target.parent.name == "tests" and (repo / target.parent.parent / "Cargo.toml").is_file():
                return small, True
    return small, False




def merge_obligations(report, area):
    """Compare the planned commands and paths, independent of where each check writes."""
    # An orchestration gate can also record a host command it ran on behalf
    # of another gate. Only that plan's own output directory may vary.
    suffix = f" --artifact-dir {area / 'host-gates'}"

    def command_key(command):
        if (command.startswith("cargo run --package xtask -- autogenesis host-gate --gate-id ")
                and command.endswith(suffix)):
            return command.removesuffix(suffix), True
        return command, False

    obligations = {}
    for gate in report["gates"]:
        key = gate["gate_id"]
        if key in obligations:
            raise ValueError("duplicate merge gate")
        covered = gate.get("covered_tests")
        if covered is not None and not isinstance(covered, list):
            raise ValueError("invalid covered tests")
        obligations[key] = (command_key(gate["command"]), gate.get("completion_contract"),
                            sorted(gate.get("changed_paths", ())),
                            None if covered is None else [command_key(test) for test in covered])
    return obligations



def verified_merge_warnings(live, impact, cycle, files):
    """Account for every live obligation against the sealed impact, including unstarted ones."""
    def require(ok):
        if not ok:
            raise ValueError("incomplete local merge warning evidence")

    require(impact["acceptance_eligible"] is True and impact["base"] == cycle["base"]
            and impact["git"]["commit"] == cycle["git"]["commit"]
            and live["schema"] == "kagiroi.autogenesis.development_cycle_live_requirements.v1"
            and live["source_generation"] == cycle["source_generation"] and live["cycle_id"] == cycle["cycle_id"]
            and live["acceptance_eligible"] is False and live["release_proof"] is False
            and live["required"] is True and live["source_probe_failure"] is None)
    expected = {}
    for item in impact["classifications"]:
        if item.get("requires_live") is True:
            require(item["acceptance_eligible"] is True)
            key = (item["scenario"], item["live_evidence_contract"])
            expected.setdefault(key, set()).add(item["path"])
    requirements = [{"scenario":scenario, "evidence_contract":contract, "changed_paths":sorted(paths)}
                    for (scenario, contract), paths in sorted(expected.items())]
    results, skipped = live["results"], live["unevaluated_requirements"]
    require(skipped and requirements == live["requirements"]
            and len(requirements) == live["required_requirement_count"] == len(results) + len(skipped)
            and len(results) == live["completed_requirement_count"]
            and live["blocking_reason"] == skipped[0]["blocking_reason"])
    seen = set()
    for row in results + skipped:
        index = row["requirement_index"]
        require(type(index) is int and 0 <= index < len(requirements) and index not in seen)
        seen.add(index)
        requirement = requirements[index]
        require(row["scenario"] == requirement["scenario"]
                and row["evidence_contract"] == requirement["evidence_contract"] == "kagiroi.autogenesis.dev_loop_closeout.v1")
    for row in results:
        artifact = row["artifact"]
        name = str(Path(artifact["path"]).relative_to("out/reactor/development-cycle-v1"))
        require(row["command_result_ok"] is True and row["acceptance_eligible"] is True
                and row["validation"]["acceptance_eligible"] is True and row["validation"]["failures"] == []
                and row["changed_paths"] == requirements[row["requirement_index"]]["changed_paths"]
                and artifact["exists"] is True and name.startswith("live/") and name.endswith("/dev-loop-closeout.json")
                and artifact["digest"] == "sha256:" + files[name])
    for row in skipped:
        pre = row["preselection"]
        reason = row["blocking_reason"]
        require(row["acceptance_eligible"] is False and row["stopped_after_scenario"] is None
                and pre["target_started"] is False and pre["blocking_reason"] == reason
                and not {"command_result_ok","validation","artifact"}.intersection(row))
        if row["evaluation"] == "not_started_no_live_path":
            require(pre["structurally_unsupported"] is True and pre["path"] == "missing" and reason in {
                "LIVE_VERIFICATION_PATH_MISSING", "LIVE_KERNEL_ABI_PATH_UNSUPPORTED",
                "LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED"})
        else:
            require(row["evaluation"] == "not_started_founder_unregistered"
                    and pre["structurally_unsupported"] is False and reason == "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED"
                    and pre["path"] in {"self_host_image_cold_boot_readback_restore",
                        "swap_supervisor_handoff_rollback_and_restore", "self_host_compiler_runtime_and_restore",
                        "self_host_embedded_orchestrator_and_restore"})


def published_local_merge_cycle(repo, generation, head, base, cycle):
    """Verify the local execution outcome against the broker's immutable publication."""
    try:
        return _published_local_merge_cycle(repo, generation, head, base, cycle)
    except (KeyError, TypeError, OSError) as exc:
        raise ValueError("incomplete published local merge cycle: " + str(exc)) from exc


def _published_local_merge_cycle(repo, generation, head, base, cycle):
    def need(ok, message):
        if not ok:
            raise ValueError("invalid published local merge cycle: " + message)

    def checked_file(path, digest, size=None):
        need(path == path.resolve() and path.is_file(), "indirect or absent file")
        if size is None:
            data = path.read_bytes()
            need("sha256:" + hashlib.sha256(data).hexdigest() == digest, "file digest: " + path.name)
            return data
        computed = hashlib.sha256()
        read_bytes = 0
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                computed.update(block)
                read_bytes += len(block)
        need(read_bytes == size and "sha256:" + computed.hexdigest() == digest, "snapshot file: " + path.name)

    repo = repo.resolve()
    root = Path("out/reactor/development-cycle-v1")
    cycle_id = cycle["cycle_id"]
    need(isinstance(cycle_id, str) and cycle_id and Path(cycle_id).name == cycle_id
         and cycle_id not in (".", ".."), "invalid cycle ID")
    pointer_file = repo / root / "broker-process-exit-current.json"
    need(pointer_file == pointer_file.resolve(), "indirect current pointer")
    pointer = json.loads(pointer_file.read_bytes())
    snap = root / "cycles" / cycle_id
    manifest_path = str(snap / "cycle-manifest.json")
    need(pointer["schema"] == "kagiroi.build_flight_broker.development_cycle_diagnostic_pointer.v1"
         and pointer["snapshot_path"] == str(snap) and pointer["manifest_path"] == manifest_path
         and pointer["snapshot_manifest"] == {"path": manifest_path, "digest": pointer["manifest_digest"]}
         and pointer["acceptance_eligible"] is False and pointer["release_proof"] is False
         and pointer["cycle_id"] == cycle_id and pointer["source_generation"] == generation, "current publication")
    manifest = json.loads(checked_file(repo / manifest_path, pointer["manifest_digest"]))
    terminal_ref = pointer["final_broker_terminal"]
    terminal_path = Path(terminal_ref["path"])
    owners = Path("out/run/build-broker/owner-artifacts-v2")
    need(terminal_path.parent.parent.parent == owners and terminal_path.name == "terminal.json", "owner path")
    terminal = json.loads(checked_file(repo / terminal_path, terminal_ref["digest"]))
    wanted_terminal = owners / terminal["action_id"] / (str(terminal["lease_epoch"]) + "." + terminal["owner_nonce"]) / "terminal.json"
    need(terminal_path == wanted_terminal and terminal["schema"] == "kagiroi.build_flight_broker.terminal.v2"
         and terminal["contract"] == "BuildFlightBrokerTerminalV2" and terminal["complete"] is True
         and terminal["role"] == "owner" and terminal["verdict"] == {"acceptance_eligible":False,"blocked":False,"blocking_reason":"not_applicable","exit_code":0,"status":"done"}
         and terminal["acceptance_eligible"] is False and terminal["release_proof"] is False
         and "sha256:" + terminal["source_generation"] == generation
         and terminal["snapshot_manifest"] == {"required": True, **pointer["snapshot_manifest"]}, "owner terminal")

    publication_path = (repo / terminal_path).with_name("publication.json")
    owner = terminal["owner_artifacts"]
    need(Path(owner["publication_path"]) == publication_path, "indirect owner publication")
    publication = json.loads(checked_file(publication_path, owner["publication_digest"]))
    need(publication["schema"] == "kagiroi.build_flight_broker.publication.v2"
         and all(publication[key] == terminal[key] for key in ("action_id","lease_epoch","owner_nonce","source_generation"))
         and publication["snapshot_required"] is True and publication["release_proof"] is False
         and publication["snapshot_manifest_digest"] == pointer["manifest_digest"]
         and Path(publication["snapshot_manifest_path"]) in (Path(manifest_path), repo / manifest_path), "owner publication")

    diagnostics = [entry for entry in terminal["diagnostics"] if Path(entry["path"]).name == "native-same-posix-session-diagnostic.json"]
    need(len(diagnostics) == 1, "native execution diagnostic")
    diag = diagnostics[0]
    diagnostic_path = (repo / terminal_path).with_name("native-same-posix-session-diagnostic.json")
    need(Path(diag["path"]) == diagnostic_path, "indirect native diagnostic")
    native = json.loads(checked_file(diagnostic_path, diag["digest"]))
    need(native["contract"] == "NativeSamePosixSessionDiagnosticV1"
         and native["execution_class"] == "authority-free-local-diagnostic"
         and native["acceptance_eligible"] is False and native["release_proof"] is False, "native execution class")

    reason = "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF"
    need(manifest["schema"] == "kagiroi.autogenesis.development_cycle_snapshot.v2"
         and manifest["cycle_id"] == cycle_id and manifest["source_generation"] == generation
         and manifest["git"]["commit"] == head and manifest["git"]["dirty"] is False
         and manifest["release_proof"] is False and manifest["acceptance_eligible"] is False
         and manifest["blocking_reason"] == reason and manifest["artifact_root"] == str(root), "snapshot source")
    files = {}
    for row in manifest["files"]:
        name = row["path"]
        path = Path(name)
        need(not path.is_absolute() and path.as_posix() == name and ".." not in path.parts
             and name not in files, "invalid manifest file")
        checked_file(repo / snap / path, "sha256:" + row["sha256"], row["size"])
        files[name] = row["sha256"]
    need(len(files) == manifest["file_count"], "snapshot file count")
    required = ("development-cycle.json", "development-cycle-slo.json", "broker-process-exit-observation.json",
                "gate-plan/autogenesis-gate-plan.json", "live/development-cycle-live-requirements.json")
    for name in required:
        checked_file(repo / root / name, "sha256:" + files[name])
    need(json.loads((repo / snap / "development-cycle.json").read_bytes()) == cycle, "cycle changed")
    warnings = cycle.get("local_merge_with_warnings") is True
    event = "DevelopmentCycleMergeWithWarnings" if warnings else "DevelopmentCycleAccepted"
    need(cycle["schema"] == "kagiroi.autogenesis.development_cycle.v1"
         and cycle["verdict"] == "diagnostic_only" and cycle["status"] == "done"
         and cycle["base"] == base and cycle["blocking_reason"] == reason
         and cycle["source_generation"] == cycle["final_source_generation"] == generation
         and cycle["git"]["commit"] == head and cycle["git"]["dirty"] is False
         and cycle["execution_lane"] == "local_interactive"
         and cycle["functional_acceptance_eligible"] is (not warnings) and cycle["slo_local_acceptance_eligible"] is True
         and all(cycle[key] is False for key in ("blocked","plan_only","source_generation_stale","parent_closeout_accepted","release_proof","acceptance_eligible"))
         and cycle["structured_terminal_event"]["event"] == event
         and cycle["structured_terminal_event"]["measurement_owner"] == "BuildFlightBrokerV1", "functional local outcome")
    phases = {phase["phase"]:phase for phase in cycle["phases"]}
    need(len(phases) == len(cycle["phases"])
         and {"generation_preparation","goal_current","impact","preflight","gate_plan","live","cleanup","review_decision"} == set(phases)
         and all(p["status"] in ("passed","not_required") for k,p in phases.items()
                 if not warnings or k not in ("live","review_decision"))
         and phases["gate_plan"]["status"] == "passed"
         and phases["live"]["status"] == ("warning" if warnings else "passed"), "incomplete phases")
    for p in phases.values():
        reference = p["artifact"]
        if reference.get("exists") is not True:
            need(p["status"] == "not_required", "missing required phase")
            continue
        name = str(Path(reference["path"]).relative_to(root))
        need(files.get(name) and reference["digest"] == "sha256:" + files[name], "unbound phase")
    if warnings:
        def phase_record(key, name):
            need(phases[key]["artifact"]["path"] == str(root / name), "unexpected warning artifact")
            return json.loads(checked_file(repo / snap / name, "sha256:" + files[name]))
        review = phase_record("review_decision", "review-decision.json")
        need(review["decision"] == "local_merge_with_warnings" and review["acceptance_eligible"] is False
             and review["cycle_id"] == cycle_id and review["source_generation"] == generation
             and phases["review_decision"]["status"] == "warning"
             and all(phases[k]["status"] == "passed" for k in ("generation_preparation", "goal_current", "impact", "cleanup"))
             and all(p["source_generation_matches"] is True for p in phases.values()), "local merge review")
        verified_merge_warnings(phase_record("live", "live/development-cycle-live-requirements.json"),
                                phase_record("impact", "impact/autogenesis-impact-report.json"), cycle, files)
    observation = json.loads((repo / snap / "broker-process-exit-observation.json").read_bytes())
    need(observation["cycle_id"] == cycle_id and observation["wrapper_exit_code"] == 0
         and observation["terminal_event"] == cycle["structured_terminal_event"]
         and observation["status"] == "done" and observation["verdict"] == "diagnostic_only"
         and observation["blocking_reason"] == reason and observation["slo_met"] is True
         and observation["acceptance_eligible"] is False and observation["release_proof"] is False,
         "process exit observation")
    return pointer["manifest_digest"]


def interrupted_cycle(repo):
    """Spot an interrupted reset before preparing an image. The Rust owner
    still validates the complete inventory. Never move or infer a verdict."""
    area = repo / "out/reactor/development-cycle-v1"
    if (not os.path.lexists(area / "current-cycle-reset.json")
            or os.path.lexists(area / "development-cycle.json")
            or os.path.lexists(repo / ".git/kagiroi/build-broker/active.json")):
        return None
    return (f"PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING_WITH_OWNED_ARTIFACTS: {area} に"
            "検査の途中記録だけが残っています。実行元と子プロセスの終了を確認し、"
            "中断した回の作業用ファイルだけを証跡として退避してから run を再試行してください。"
            "履歴、公開済みの記録、所有者不明のファイルはそのまま残してください")


def reject_stale_cargo_inputs(repo):
    """Early rejection only. The full boundary verifier still owns the decision."""
    ledger = repo / POLICY / "kernel_linux_policy_backflow_counts.txt"
    if not ledger.is_file() or ledger.is_symlink():
        return
    # Never treat a path supplied by a ledger as an arbitrary file to open.
    allowed = {"Cargo.toml", "Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml",
               "abi/Cargo.toml", "kernel/Cargo.toml", "kagiroi_test/Cargo.toml"}
    for line in ledger.read_text().splitlines():
        fields = line.split("|")
        if len(fields) != 3 or fields[0] != "cargo_authority" or fields[1] not in allowed:
            continue
        _, name, expected = fields
        path = repo / name
        if path.is_file() and path.resolve() == path:
            actual = hashlib.sha256(path.read_bytes()).hexdigest()
            if expected != actual:
                raise ValueError(f"Cargo authority `{name}` drifted: expected={expected} actual={actual}"
                                 f"\n変更内容を確認し、{ledger} の cargo_authority を照合してください")


def merge_preview(repo, run, generation, base, head):
    if not re.fullmatch(r"[0-9a-f]{32}", run):
        raise ValueError("invalid merge plan id")
    path = repo / "out/review/verification-stages" / run / "autogenesis-gate-plan.json"
    preview = json.loads(path.read_bytes())
    if (preview.get("acceptance_eligible") is not True or preview.get("completion_acceptance_eligible") is not False
            or preview["run_invalidated"].get("executed") is not False
            or preview["source_generation"] != generation or preview["base"] != base
            or preview["git"]["commit"] != head or preview["verification_scope"]["stage"] != "merge"
            or type(preview.get("live_closeout_required")) is not bool):
        raise ValueError("merge preview no longer describes the candidate")
    return preview


def staged_check(stage, base, repo=None, *, include_live=False, reserve_guest_first=False):
    """`development` samples the change; `merge` runs every gate the change
    reaches plus the baseline of every merge; `exhaustive` runs the complete
    local gate set whatever the change is."""
    repo = ROOT if repo is None else repo
    base = revision(repo, base)
    merging = stage != "development"
    def prepare_metadata(preview=None):
        # check-pins already collects both metadata captures. Reject stale Cargo
        # inputs before building the worker or waiting for a shared VM.
        paths = (entry.get("path", "") for entry in (preview or {}).get("changed_path_mapping", ())
                 if isinstance(entry, dict))
        pinned = {"Cargo.lock", "kernel/build.rs", ".cargo/config.toml", "rust-toolchain.toml"}
        changed = any(path in pinned or Path(path).name == "Cargo.toml" for path in paths)
        action = "check-pins" if changed else "metadata"
        subprocess.run([sys.executable, "-I", "-S", str(repo / "scripts/kagiroi_dev_cycle.py"), action],
                       cwd=repo, check=True)

    if merging:
        head = checked_head(repo)
        reject_stale_cargo_inputs(repo)
        subprocess.run(["git", "merge-base", "--is-ancestor", base, head], cwd=repo, check=True)
    small, check_pins = (False, False) if merging else development_inputs(repo, base)
    if check_pins:
        subprocess.run([sys.executable, "-I", "-S", str(repo / "scripts/kagiroi_dev_cycle.py"), "check-pins"],
                       cwd=repo, check=True)
    generation = source(repo)
    area = Path("out/review/verification-stages") / secrets.token_hex(16)
    (repo / area).mkdir(parents=True, mode=0o700)
    print(f"{stage} verification: {area}", flush=True)
    # The shared planner and host gates are compiled into both tools. Avoid
    # rebuilding the guest/application dependency graph to start a sample.
    # Merge verification still owns the full boundary checker and live path.
    planner = ["kagiroi_dev_controller", "--"] if small else ["xtask", "--", "autogenesis"]
    command = ["cargo", "run", "--package", *planner, "gate-plan", "--base", base,
               "--artifact-dir", str(area), "--verification-stage", stage]
    flags = ["--full"] if stage == "exhaustive" else []
    plan_path = repo / area / "autogenesis-gate-plan.json"
    cycle_owns_gates = False
    if include_live:
        if stage != "merge":
            raise ValueError("guest integration requires merge verification")
        # Only plan here. The one chosen executor executes the whole host
        # inventory; no previous cycle's pass is imported into a new run.
        flight("verification-merge-plan", 300, [*command, *flags], cwd=repo)
        preview = merge_preview(repo, area.name, generation, base, head)
        if source(repo) != generation:
            raise ValueError("candidate moved during merge planning")
        cycle_owns_gates = preview["live_closeout_required"]
    if cycle_owns_gates:
        if problem := interrupted_cycle(repo):
            raise ValueError(problem)
        reason = contained_boundary_reason(stage, preview)
        if reason is not None:
            print("contained boundary check: " + reason, flush=True)
            prepare_metadata(preview)
            contained_boundary_check(repo)
        if checked_head(repo) != head or source(repo) != generation:
            raise ValueError("candidate moved before the development cycle")
        cycle_root = Path("out/reactor/development-cycle-v1")
        cycle_path = repo / cycle_root / "development-cycle.json"
        old_id = json.loads(cycle_path.read_bytes()).get("cycle_id") if cycle_path.is_file() else None
        guest_option = ["--reserve-guest-first"] if reserve_guest_first else []
        preview_option = ["--merge-preview", area.name] if "guest_preparations" in preview else []
        subprocess.run([sys.executable, "-I", "-S", str(repo / "scripts/kagiroi_dev_cycle.py"),
                        "run", "--base", base, "--merge-gates", "--ensure-target", "--local-merge-warnings",
                        *preview_option, *guest_option],
                       cwd=repo, check=True)
        cycle = json.loads(cycle_path.read_bytes())
        if not cycle.get("cycle_id") or cycle["cycle_id"] == old_id:
            raise ValueError("the fresh merge cycle did not close the required guest scenarios")
        # The local broker publishes after the child exits. Evaluate the final record,
        # its guest closeouts and the gate plan from that one verified snapshot.
        published_local_merge_cycle(repo, generation, head, base, cycle)
        artifacts = cycle_root / "cycles" / cycle["cycle_id"]
        cycle = json.loads((repo / artifacts / "development-cycle.json").read_bytes())
        live = json.loads((repo / artifacts / "live/development-cycle-live-requirements.json").read_bytes())
        warnings = cycle.get("local_merge_with_warnings") is True
        expected_live_pass = not warnings
        if (live["cycle_id"] != cycle["cycle_id"]
                or cycle["git"]["commit"] != head or cycle["base"] != base or cycle["source_generation"] != generation
                or cycle["final_source_generation"] != generation or cycle["verdict"] != "diagnostic_only"
                or live["source_generation"] != generation or live["acceptance_eligible"] is not expected_live_pass
                or live["required"] is not True or not live["required_requirement_count"]
                or (not warnings and live["completed_requirement_count"] != live["required_requirement_count"])):
            raise ValueError("the fresh merge cycle did not close the required guest scenarios")
        if warnings:
            for row in live["unevaluated_requirements"]:
                print(f'警告 実ゲスト検査未実施 {row["scenario"]}  {row["blocking_reason"]}', file=sys.stderr)
            print(f'ローカル統合のみ。実ゲスト検証は未完了です。記録 {repo / artifacts / "live/development-cycle-live-requirements.json"}',
                  file=sys.stderr, flush=True)
        area = artifacts / "gate-plan"
        report = json.loads((repo / area / "autogenesis-gate-plan.json").read_bytes())
        if (merge_obligations(report, cycle_root / "gate-plan") != merge_obligations(preview, plan_path.parent.relative_to(repo))
                or contained_boundary_reason(stage, report) != reason):
            raise ValueError("the executed merge gate inventory differs from the preview")
    else:
        if merging:
            prepare_metadata()
        flight("verification-" + stage, 3600 if merging else 600,
               [*command, "--run-invalidated", *flags], cwd=repo)
        report = json.loads(plan_path.read_bytes())
    return verified_stage_report(stage, base, repo, area, report, generation,
                                 head if merging else None, merging, cycle_owns_gates)


def verified_stage_report(stage, base, repo, area, report, generation, head, merging, cycle_owns_gates):
    run = report["run_invalidated"]
    if (source(repo) != generation or report["source_generation"] != generation
            or report["base"] != base or report["verification_scope"]["stage"] != stage):
        raise ValueError("verification inputs changed")
    if stage == "development" and report["verification_scope"].get("accepted_noop") is True:
        return
    if (report.get("completion_acceptance_eligible") is not True
            or run.get("all_passed") is not True or run.get("completion_status") != "passed"):
        raise ValueError("the selected gates did not all pass" + explain(report, repo / area))
    if merging:
        if checked_head(repo) != head or report["git"]["commit"] != head:
            raise ValueError("candidate changed during merge verification")
        plan_path = repo / "crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json"
        plan = json.loads(plan_path.read_bytes())
        required = {"whole_lane_a", "whole_lane_b", "payload_partial", "payload_once"}
        if set(plan["gates"]) != required:
            raise ValueError("unexpected exhaustive fault matrix inventory")
        # The plan carries the matrix whole or not at all: a change that reaches
        # none of its groups runs none, and then no group may report either.
        if not any("--features fault-matrix" in gate["command"] for gate in report["gates"]):
            required = set()
        passed = set()
        for gate in report["gates"]:
            test = repo / area / "host-tests" / (gate["gate_id"] + ".json")
            if not test.is_file():
                continue
            child = json.loads(test.read_bytes())
            cover = child.get("fault_matrix_coverage")
            if not cover:
                continue
            group = cover["gate"]
            cases = sum(t["cases"] for t in plan["gates"][group]["tests"].values())
            if (group in passed or child["source_generation"] != generation
                    or cover["acceptance_eligible"] is not True
                    or cover["cases_executed"] != cases or cover["cases_planned"] != cases):
                raise ValueError("incomplete or duplicate exhaustive fault matrix result")
            passed.add(group)
        if passed != required:
            raise ValueError("missing exhaustive fault matrix groups")
        # The host suite is a prerequisite and already ran the boundary
        # checker. Where the change calls for it, the governed check runs
        # through the checkout's exact contained VM entry before integration.
        reason = contained_boundary_reason(stage, report)
        print("contained boundary check: " + (reason or "not required (host boundary-policy gate passed)"),
              flush=True)
        if reason is not None and not cycle_owns_gates:
            contained_boundary_check(repo)
        if checked_head(repo) != head or source(repo) != generation:
            raise ValueError("candidate moved during the boundary check")
    return report


@contextmanager
def prepared_verifier(candidate, verifier, owner, base):
    """Keep SwiftPM output in the designated checkout across candidate commits."""
    sys.path.insert(0, str(ROOT / "scripts"))
    import kagiroi_parallel_workspace as workspace
    candidate = workspace.repository(candidate)
    verifier = workspace.repository(verifier)
    if (candidate == verifier or candidate in verifier.parents or verifier in candidate.parents
            or not (verifier / ".git").is_dir()):
        raise ValueError("検査専用の独立したレーンを指定してください")
    head = checked_head(candidate)
    base = revision(candidate, base)
    git(candidate, "merge-base", "--is-ancestor", base, head)
    # A lease lock covers the source switch and verification. A second caller
    # or a concurrent release cannot replace the source or retire the lane.
    with workspace.lane_lock(verifier) as directory:
        lease = workspace._locked_lease(directory, verifier.name)
        raw = directory.read(workspace.MANIFEST.name, 4 << 20, True, "workspace_manifest_invalid")
        manifest = json.loads(raw or b"null")
        if not isinstance(manifest, dict) or manifest.get("schema") != workspace.SCHEMA:
            raise ValueError("検査専用レーンの記録を確認できません")
        if (not lease or workspace.lease_state(lease, int(time.time())) != "active"
                or lease["owner"] != owner or manifest.get("owner") != owner
                or manifest.get("workspace") != str(verifier) or manifest.get("complete") is not True
                or manifest.get("name") != verifier.name or owner.startswith(workspace.TASK_OWNER_PREFIX)
                or workspace.RETIRED_TASK_MARKER in manifest):
            raise ValueError("検査専用レーンの所有者・利用期限を確認できません")
        # This lane exists to keep its outputs between merges; say so to the storage lifecycle.
        hold = verifier / workspace.storage_lifecycle().OUTPUT_HOLD
        hold.parent.mkdir(parents=True, exist_ok=True)
        hold.touch()
        # Preserve any pre-existing edits or pending owner. The scheduler lock
        # protects the checkout switch against an already admitted writer.
        with workspace.storage_lifecycle().checkout_mutation_guard(verifier):
            checked_head(verifier)
            pin = "refs/kagiroi/verifier-input"
            workspace.git(verifier, "fetch", "--update-shallow", "--no-tags", "--", str(candidate), "+" + head + ":" + pin)
            git(verifier, "merge-base", "--is-ancestor", base, pin)
            workspace.git(verifier, "switch", "--no-overwrite-ignore", "--detach", pin)
            if checked_head(verifier) != head:
                raise ValueError("検査先のコミットが一致しません")
        entry = verifier / BROKER
        if not entry.is_file() or subprocess.run([str(entry), "--print-source-generation"], cwd=verifier,
                                                  stdin=subprocess.DEVNULL, capture_output=True).returncode:
            subprocess.run([sys.executable, "-I", "-S", "scripts/kagiroi_broker_install.py"],
                           cwd=verifier, check=True)
        print(f"検査先 {verifier}  対象 {head}  基準 {base}", flush=True)
        yield verifier, head, base
        if checked_head(candidate) != head or checked_head(verifier) != head:
            raise ValueError("検査中にコミットが変わりました")


def merge_candidate(candidate, *, destination=None, original=None, expected_base=None,
                    reserve_guest_first=False):
    destination = ROOT if destination is None else destination
    candidate = Path(candidate).resolve()
    if candidate == destination or git(destination, "symbolic-ref", "--short", "HEAD") != "master":
        raise ValueError("merge requires the destination master and a separate candidate checkout")
    base, tested = checked_head(destination), checked_head(candidate)
    if expected_base is not None and base != expected_base:
        raise ValueError("統合先 master のコミットが変わりました")
    if Path(git(candidate, "rev-parse", "--show-toplevel")).resolve() != candidate:
        raise ValueError("candidate must be a checkout root")
    # Candidates have independent brokers and source trees. Never reserve
    # master while building, testing or waiting for a guest. A result still
    # belongs to exactly one (base, candidate) pair.
    report = staged_check("merge", base, candidate, include_live=True,
                          reserve_guest_first=reserve_guest_first)
    if report["base"] != base or report["git"]["commit"] != tested:
        raise ValueError("candidate or destination moved before verification")
    # Transfer objects without publishing refs or rewriting FETCH_HEAD.
    # Check the pair under the lock *after* any slow transfer.
    git(destination, "fetch", "--no-tags", "--no-write-fetch-head", str(candidate), tested)
    lock_path = Path(git(destination, "rev-parse", "--absolute-git-dir")) / "kagiroi-merge.lock"
    with lock_path.open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if ((original is not None and checked_head(original) != tested)
                or checked_head(candidate) != tested or checked_head(destination) != base
                or git(destination, "symbolic-ref", "--short", "HEAD") != "master"):
            raise ValueError("candidate or destination moved during verification")
        git(destination, "merge", "--ff-only", tested)
        actual = revision(destination, "refs/heads/master")
        if actual != tested:
            raise ValueError(f"master が検査済みの {tested} と一致しません（現在 {actual}）。"
                             "統合先の Git 履歴と浅いクローンの境界を確認してください。")


def warm():
    """Seed the controller and the workspace check a merge will actually run."""
    flight("warm-xtask", 1800, ["cargo", "build", "--package", "xtask"], cwd=ROOT)
    # Match the default-profile check in autogenesis_core::cargo_artifact_policy.
    # A second dev variant would be carried into every new lane and rebuilt on
    # its first merge. Keep the ordinary controller and caller's environment.
    environment = dict(os.environ, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0",
                       CARGO_PROFILE_DEV_SPLIT_DEBUGINFO="off")
    flight("warm-workspace", 1800, ["cargo", "check", "--workspace"], cwd=ROOT, env=environment)


def desktop_image_query(cpp, x64=None):
    """Use a new report for each query. The broker binds the input for this flight."""
    path = Path("out/review/compat-rootfs/desktop-" + secrets.token_hex(12) + ".json")
    query = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64",
             "check", "compat-rootfs", "--out", str(path)]
    if cpp:
        query.append("--cpp-guest")
    if x64 is not None:
        if not re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", x64):
            raise ValueError("desktop: invalid x64 guest label")
        query.extend(["--x64-guest", x64])
    status = "fresh"
    try:
        flight("compat-rootfs-query", 720, query, cwd=ROOT)
    except subprocess.CalledProcessError as exc:
        if exc.returncode != 3:
            raise
        status = "stale"
    report = json.loads((ROOT / path).read_bytes())
    if (not isinstance(report, dict) or report.get("schema") != "kagiroi.compat_rootfs.freshness.v1"
            or report.get("bound_flight") is not True or report.get("state") != status
            or report.get("materialize_scope") != "compat-rootfs-materialize"):
        raise ValueError(f"desktop: inconsistent rootfs query ({path})")
    inputs = report.get("expected_inputs")
    if (not isinstance(inputs, dict) or inputs.get("schema") != "kagiroi.compat_rootfs.builder_inputs.v1"
            or inputs.get("codex_native_package_sha256") is not None
            or ("x64_guest" in inputs) != (x64 is not None)
            or (x64 is not None and (not isinstance(inputs["x64_guest"], dict)
                                     or inputs["x64_guest"].get("schema") != "kagiroi.dawn.x64_guest.v1"
                                     or inputs["x64_guest"].get("label") != x64
                                     or not re.fullmatch("[a-f0-9]{64}", str(inputs["x64_guest"].get("runner_sha256")))))
            or ("cpp_guest" in inputs) != cpp or (cpp and not inputs["cpp_guest"])):
        raise ValueError(f"desktop: unexpected image profile ({path})")
    if status == "fresh":
        if report.get("reasons") != [] or not re.fullmatch("[a-f0-9]{64}", str(report.get("rootfs_sha256"))):
            raise ValueError(f"desktop: image digest missing ({path})")
        return None
    # Do not overwrite another development profile or a disk whose inputs
    # no longer agree with its stamp. The operator can inspect the report.
    reasons = report.get("reasons")
    if not isinstance(reasons, list) or not reasons or not all(isinstance(r, str) for r in reasons):
        raise ValueError(f"desktop: no reason for image change ({path})")
    image = ROOT / "dist/compat/rootfs.cpio"
    if image.is_symlink() or (image.exists() and not set(reasons) <= {
            "builder_changed", "wayland_keymap_changed", "guest_services_changed",
            "agent_workspace_remote_url_changed", "cpp_guest_inputs_changed", "x64_guest_inputs_changed"}):
        raise ValueError(f"desktop: preserving existing image, inspect {path} or use a separate checkout")
    # Reconstruct exactly the selected desktop. The report cannot add a
    # command, an output path or another application collection.
    args = report.get("materialize_argv")
    command = ["python3", "scripts/build_compat_rootfs.py", "--keep-cache"]
    remote = inputs.get("agent_workspace_remote_url_sha256")
    if remote is not None:
        url = args[4] if isinstance(args, list) and len(args) > 4 else None
        if (not isinstance(url, str) or len(url) > 512
                or not re.fullmatch(r"https://[^@:/?#\s]+/[^?#\s]+", url)
                or any(part in ("", ".", "..") for part in url.split("/")[3:])
                or hashlib.sha256(url.encode()).hexdigest() != remote):
            raise ValueError(f"desktop: remote input mismatch ({path})")
        command.extend(["--agent-workspace-remote-url", url])
    if cpp:
        command.append("--cpp-guest")
    if x64 is not None:
        command.extend(["--x64-guest", x64])
    if args != command:
        raise ValueError(f"desktop: unexpected materialization arguments ({path})")
    return command


def prepare_desktop_image(cpp, x64=None):
    command = desktop_image_query(cpp, x64)
    if command is not None:
        flight("compat-rootfs-materialize", 1440, command, cwd=ROOT)
        if desktop_image_query(cpp, x64) is not None:
            raise ValueError("desktop: image still stale after provisioning")


@contextmanager
def saving(what):
    """Sends what is saved to the desktop while it runs. None: nothing is watched."""
    if what is None:
        yield
        return
    watcher = subprocess.Popen([sys.executable, "-I", "scripts/kagiroi_update.py", "watch", *what], cwd=ROOT)
    try:
        yield
    finally:
        watcher.terminate()
        watcher.wait()


def desktop(renderer, timeout, workbench=None, codex_package=None, size=None, start_size=None,
            scale=None, cpp=False, x64=None, watch=None):
    """Boot the desktop in a QEMU window for a person; the guest shows which renderer it uses.

    With `workbench` it also shows what this Mac's work server recorded, and says when this
    session ends: the broker ends it `timeout` seconds from now, build included."""
    if renderer != "cpu":
        # The provider comes from the per-user cache. Without it the run draws on the CPU.
        subprocess.run([sys.executable, "scripts/kagiroi_dawn_provider.py"], cwd=ROOT,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    environment = dict(os.environ)
    if sys.platform == "darwin":
        environment.setdefault("KAGIROI_QEMU_ACCEL", "hvf")
    command = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64",
               "run", "--desktop", "--desktop-renderer", renderer]
    if cpp:
        command.append("--cpp-guest")
        # Use the verified selection only. Trial variants have their own driver.
        environment.setdefault("DISPLAYOS_FEATURES", "cpp-notes")
    if x64 is not None:
        command.extend(["--x64-guest", x64])
    if codex_package is not None:
        command += ["--with-net", "--dawn-codex-workspace", "--codex-native-package",
                    str(Path(codex_package).expanduser().resolve())]
    if workbench:
        command += ["--workbench", workbench,
                    "--session-ends-unix-ms", str(int((time.time() + timeout) * 1000))]
    if size is not None:
        # The image is built for this size and the display device is given the same one.
        command += ["--res", size]
    if start_size is not None:
        command += ["--desktop-start-res", start_size]
    if scale is not None:
        # DisplayOS is built for this scale; xtask refuses one the display cannot hold.
        command += ["--scale", scale]
    with saving(watch):
        flight("desktop", timeout, command, cwd=ROOT, env=environment)


def watched(what):
    """What `desktop --watch` was given, for the updates' own tool."""
    sys.path.insert(0, str(ROOT / "scripts"))
    import kagiroi_update
    try:
        return [one if one in kagiroi_update.CORES else
                kagiroi_update.name_of(one) and str(Path(one).resolve()) for one in what]
    except kagiroi_update.Failed as error:
        raise ValueError(f"--watch: {error}") from None


def prepare_updates():
    """Give the desktop's disk the package store its updates arrive in. A desktop
    without one still starts; it only takes no updates while it runs."""
    sys.path.insert(0, str(ROOT / "scripts"))
    import kagiroi_update
    try:
        if kagiroi_update.prepare(ROOT / kagiroi_update.DISK) == "old":
            print("desktop: this disk takes updates from the next start on")
    except (kagiroi_update.Failed, OSError) as error:
        print(f"desktop: updates while it runs are off: {error}", file=sys.stderr)


SERVER_HOLDS_BROKER = (
    "このcheckoutでは作業サーバー（プロセス {pid}）がbrokerを使っています。brokerは一つのcheckoutで"
    "一つずつ動かすため、ここでデスクトップを起動すると、作業サーバーが終わるまで待ちます。"
    "作業サーバーは別のcheckout（独立レーンなど）で、--placement にこのcheckoutの out/cargo/debug を"
    "渡して起動します（docs/ops/runbooks/qemu-input-runbook.md「Mac側の記録の写し」）")


def workbench_server_here(root=None, server_process=None):
    """The work server that the flight running in this checkout started, or None.

    The server runs as a broker flight of its checkout for as long as it lives,
    so a desktop started in the same checkout would only wait behind it."""
    root = ROOT if root is None else Path(root)
    try:
        common = Path(git(root, "rev-parse", "--path-format=absolute", "--git-common-dir"))
        broker = int(json.loads((common / "kagiroi/build-broker/active.json").read_bytes())["pid"])
        os.kill(broker, 0)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError):
        return None
    if server_process is None:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import kagiroi_workbench
        server_process = kagiroi_workbench.server_process
    return server_process(broker)


# Below this the broker starts no check: DISK_FLOOR and DISK_GROWTH of
# crates/kagiroi_host_admission/src/managed.rs, rounded up.
LOW_DISK_BYTES = 33 << 30
INSTALL = "python3 -I -S scripts/kagiroi_broker_install.py"
RAM_TOOL = "python3 -I -S scripts/kagiroi_host_ram_release.py"
HOST_ADMISSION_CONFIG = ".git/kagiroi/host-admission.json"
ROOTFS = "dist/compat/rootfs.cpio"
# Without the config the broker hands the run no host RAM admission, and the
# gates, which start their children under it, cannot start one.
NO_HOST_ADMISSION = (
    f"メモリの配分の設定（{HOST_ADMISSION_CONFIG}）がありません。ないと、最初の検査が CHILD_PROCESS_LAUNCH_FAILED で"
    "止まります。python3 dev.py setup --dev-cycle で作れます。すでにある設定は書き換えません\n"
    "the setting that shares this Mac's memory among checks is missing; the command above creates it")
NO_ROOTFS = (
    f"起動用の書庫（{ROOTFS}）がありません。check と run はこれを入力に使います。"
    "python3 dev.py desktop --prepare-only で作れます。初回はパッケージをダウンロードします\n"
    "the boot archive that check and run use is missing; the command above builds it and downloads packages once")
GROUP_WRITABLE = (
    "この作業場所のファイルを、自分以外のユーザーも書き込めます。broker はこのままでは動きません。"
    "umask 002 で clone や pull、展開をするとこうなります。python3 dev.py setup で、その許可を外せます\n"
    "other users can write to files of this checkout, so the broker does not run; the command above corrects that")
GIB = 1 << 30
# The defaults of crates/kagiroi_host_admission. The size of one run is an
# estimate from a measured one, so a small Mac gets fewer runs at a time,
# never smaller ones.
RUN_BYTES = 12 * GIB
MIN_MEMORY_BYTES = 16 * GIB


def group_writable(root):
    """Whether others may write the checkout's folder, or a file the broker
    reads only when they may not, as in a checkout made under umask 002."""
    return any(os.path.exists(path) and os.stat(path).st_mode & 0o022 for path in (
        root, root / "xtask/support/broker-policy.v1.json", root / ".cargo/config.toml", root / "Cargo.toml"))


def unprepared(root):
    """What a check needs in this checkout that a clone does not bring."""
    found = []
    if group_writable(root):
        found.append(GROUP_WRITABLE)
    if not os.path.lexists(root / HOST_ADMISSION_CONFIG):
        found.append(NO_HOST_ADMISSION)
    if not (root / ROOTFS).is_file():
        found.append(NO_ROOTFS)
    return found


def first_host_policy(memory):
    """How the first user of a Mac shares its memory among the runs: half of
    it, or what one run takes where half is less."""
    if memory < MIN_MEMORY_BYTES:
        raise ValueError(f"check と run には {MIN_MEMORY_BYTES // GIB} GB 以上のメモリが必要です"
                         f"（この Mac は {memory // GIB} GB）。example、pkg、web はこのまま使えます")
    return {
        "contract": "kagiroi.host_ram.policy.v3",
        "budget_permille": max(500, -(-RUN_BYTES * 1000 // memory)),
        "xtask_producer_build_bytes": RUN_BYTES, "development_cycle_bytes": RUN_BYTES,
        "controller_headroom_bytes": 4 * GIB, "per_job_memory_bytes": 2 * GIB,
        "feedback": {"reserved_bytes": 0, "max_root_bytes": 0, "max_roots": 0, "max_execution_ms": 0, "allowed": []},
        "max_root_grants": 4,
    }


def create_host_admission(root=None):
    """Give this checkout the config the gates need. A Mac has one policy for
    all its checkouts: the one its ledger records, or a first one. An existing
    config is never replaced. Returns what to tell the person."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import kagiroi_host_ram_release as ram
    import kagiroi_parallel_workspace as workspace
    root = ROOT if root is None else Path(root)
    config = root / HOST_ADMISSION_CONFIG
    if not (root / ".git").is_dir() or (root / ".git").is_symlink():
        raise ValueError("git worktree で作った場所には設定を置けません。git clone で作った場所で実行してください")
    if os.path.lexists(config):
        found = workspace.host_admission_readiness(root)
        if found["status"] == "not_ready":
            raise ValueError(f"{HOST_ADMISSION_CONFIG} はありますが、使えません（{found['reason']}）。書き換えずに"
                             "止めました。内容を確かめ、別の場所へ移してから実行してください")
        return f"メモリの配分の設定はすでにあります。変更していません（{HOST_ADMISSION_CONFIG}）"
    if group_writable(root):
        raise ValueError(GROUP_WRITABLE)
    home = workspace.host_home()
    directory = home / ".kagiroi/host-ram"
    if directory.resolve() != directory:
        raise ValueError(f"{directory} の途中にシンボリックリンクがあるため、設定を作れません")
    for shared in (directory.parent, directory):
        if shared.exists() and shared.stat().st_mode & 0o077:
            raise ValueError(f"{shared} をほかのユーザーも開けるため、broker が使えません。"
                             f"chmod 700 {shlex.quote(str(shared))} を実行してください")
    memory = ram.sysctl("hw.memsize") if sys.platform == "darwin" else None
    if memory is None or not memory.isdigit():
        raise ValueError("メモリの容量を調べられません。check と run には現在 macOS が必要です")
    memory = int(memory)
    try:
        policy = ram.read_ledger(directory)["policy"]
        origin = f"この Mac のほかの作業場所と同じ配分にしました（{directory}）"
    except ram.Blocked as error:
        if str(error) != "host_ram_ledger_absent":
            raise ValueError(f"{directory / ram.LEDGER_FILE} を読めないため、設定を作れません（{error}）") from error
        policy = first_host_policy(memory)
        origin = "この Mac で最初の設定です。ほかの作業場所で設定を作ると、同じ配分になります"
    value = {
        "schema": workspace.HOST_ADMISSION_SCHEMA, "mode": "shared", "ledger_dir": str(directory),
        "policy": policy, "admission_wait_ms": workspace.HOST_ADMISSION_WAIT_MAX_MS,
        "delegating_resident_bytes": GIB // 4, "acceptance_eligible": False, "release_proof": False,
    }
    lane = None
    try:
        workspace.validate_portable_host_admission(value, home)
        lane = workspace.LaneDirectory(root, create=True)
        workspace.place_host_admission(
            root, lane, (json.dumps(value, sort_keys=True, indent=2) + "\n").encode(), home)
    except workspace.WorkspaceError as error:
        raise ValueError(f"設定を作れませんでした（{error}）") from error
    finally:
        if lane is not None:
            lane.close()
    budget = memory * policy["budget_permille"] // 1000
    return (f"メモリの配分の設定を作りました（{HOST_ADMISSION_CONFIG}）。メモリ {memory // GIB} GB のうち"
            f" {budget // GIB} GB までを検査に使い、1件に {policy['development_cycle_bytes'] // GIB} GB を見込みます。"
            f"空きが足りない検査は順番を待ちます。{origin}")


def recorded_flight(active):
    """What the flight record of this checkout means for the next flight."""
    try:
        record = json.loads(Path(active).read_bytes())
        pid = record["pid"]
        try:
            os.kill(pid, 0)
            running = True
        except ProcessLookupError:
            running = False
        except OSError:
            running = True
        if running:
            return ("slow", f"この場所で別の検査かビルドが動いています（プロセス {pid}）。新しい実行は、終わるまで待ちます\n"
                            "another run is active in this checkout; a new one waits for it")
        terminal = json.loads((Path(record["owner_evidence_root"]) / "terminal.json").read_bytes())
        reason = terminal["verdict"]["blocking_reason"]
    except (OSError, ValueError, KeyError, TypeError):
        return ("slow", "前回の実行の記録が残っていますが、そのプロセスはもうありません。次の実行が、先に片付けます\n"
                        "the last run left its record and its process is gone; the next run recovers it first")
    if reason == "broker_interrupted":
        # A remount changes the device identity on which retirement depends.
        owner = record.get("owner_repo_root")
        try:
            changed_device = (isinstance(owner, str) and isinstance(record.get("owner_repo_root_device"), int)
                              and os.stat(owner).st_dev != record["owner_repo_root_device"])
        except OSError:
            changed_device = True
        if changed_device:
            return ("stop", "前回の実行が中断された後に、このディスクの識別番号が変わったため、記録を片付けられません。"
                            "記録は消さず、別に git clone した場所で検査してください\n"
                            "the disk identity changed after an interrupted run; keep its record and use another clone")
        return ("slow", "前回の実行は中断されました。次の実行が、残ったプロセスと記録を確かめてから始めます。"
                        "中断した検査は合格になりません\n"
                        "the last run was interrupted; the next one checks what it left before it starts")
    return ("slow", f"前回の実行は {reason} で終わり、記録が残っています。次の実行が、先に片付けます\n"
                    f"the last run ended as {reason} and left its record; the next run recovers it first")


def secret_env_names(root):
    """The names (never the values) of this process's environment variables
    that the checkout's broker policy treats as secret-bearing input."""
    try:
        policy = json.loads((Path(root) / "xtask/support/broker-policy.v1.json").read_text())
        environment = policy["environment"]
        patterns = [pattern.upper() for pattern in environment["ambient_secret_name_patterns"]]
        exempt = set(environment.get("ambient_secret_scrub_exempt_internal_names", []))
        revoked = set(policy["secret_posture"].get("remote_ops_inputs_revoked_before_first_helper", []))
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return []
    return sorted(name for name in os.environ
                  if name in revoked or (name not in exempt and any(p in name.upper() for p in patterns)))


def broker_refusal(root, probe):
    """Why the broker refused to start, from its own typed rejection when it
    printed one. A secret-looking environment is a refusal of the caller's
    environment, not of the checkout, so it names the variables to leave out
    instead of asking for a reinstall."""
    try:
        reason = json.loads(probe.stdout or b"{}").get("blocking_reason")
    except (ValueError, AttributeError):
        reason = None
    if reason == "native_execution_domain_required_for_secret_bearing_execution":
        names = secret_env_names(root)
        shown = "、".join(names) if names else "名前からは特定できません"
        unset = " ".join("-u " + name for name in names or ["<NAME>"])
        return (f"秘密の値らしい名前の環境変数（{shown}）があるため、broker が起動しません。"
                f"env {unset} python3 dev.py check のように、外して実行してください\n"
                f"the broker refuses to start (exit {probe.returncode}): {reason}; run without the variables named above")
    refused = f"the broker refuses to start (exit {probe.returncode})"
    if isinstance(reason, str) and re.fullmatch(r"[a-z][a-z0-9_]{0,127}", reason):
        refused += f": {reason}"
        if reason.startswith("broker_entry_"):
            return (f"broker が今のソースと合っていないため、起動しません。python3 dev.py setup か {INSTALL} で"
                    f"導入し直してください\n{refused}")
    return f"broker が起動しません。{BROKER} --print-source-generation を実行すると、理由が表示されます\n{refused}"


def doctor(root=None, ram_dir=None):
    """What would stop or slow a check started in this checkout now, each
    with what to do about it. It reads; it changes nothing and runs no
    flight. Returns the findings as (level, text), a line in Japanese and one
    in English: `stop` means a check cannot run or complete, `slow` that it
    will wait or do extra work."""
    import shutil
    root = ROOT if root is None else Path(root)
    found = []
    try:
        source(root)
    except SourceGenerationError as error:
        found.append(("stop", str(error)))
    except OSError as error:
        found.append(("stop", f"broker を起動できません（{error}）。python3 dev.py setup で導入し直してください\n"
                      "the broker does not start; install it again"))
    try:
        common = Path(git(root, "rev-parse", "--path-format=absolute", "--git-common-dir"))
        linked = common.resolve() != (root / ".git").resolve()
        dirty = bool(git(root, "status", "--porcelain", "--untracked-files=all"))
    except (OSError, subprocess.CalledProcessError):
        found.append(("stop", "ここは Git で取得したソースのフォルダではありません\n"
                      "this directory is not a git checkout"))
        return found
    if not shutil.which("cargo"):
        found.append(("stop", "cargo が見つかりません。if [ -f \"$HOME/.cargo/env\" ]; then . \"$HOME/.cargo/env\"; fi "
                      "を、ターミナルを開くたびに実行してください\n"
                      "cargo is not on PATH; the line above adds it in each new terminal"))
    if sys.version_info < (3, 11):
        found.append(("slow", "ビルドの道具の検査には Python 3.11 以降が必要です。PATH の python3 の版を確認してください\n"
                      "the build-orchestration check needs Python 3.11 or later (tomllib, contextlib.chdir)"))
    if problem := interrupted_cycle(root):
        found.append(("slow", f"run と、OS を起動する検査だけが止まります。{problem}\n"
                      "only run and the checks that boot the OS stop: an earlier cycle was interrupted"))
    active = common / "kagiroi/build-broker/active.json"
    if linked and os.path.lexists(active):
        found.append(("stop", "ここは git worktree で作った場所です。元の場所に終わっていない実行の記録があるため"
                              f"（{active}）、元の場所で次の実行が済むまで始められません。別に git clone した場所を使ってください\n"
                              "this is a linked worktree and its main checkout has an unfinished run; use another clone"))
    elif linked:
        found.append(("slow", "ここは git worktree で作った場所です。元の場所と合わせて、一度に1つしか実行できません。"
                              "並べて作業するなら、別に git clone した場所を使ってください\n"
                              "this is a linked worktree: it and its main checkout run one at a time"))
    elif os.path.lexists(active):
        found.append(recorded_flight(active))
    found.extend(("stop", text) for text in unprepared(root))
    if dirty:
        found.append(("slow", "コミットしていない変更があります。check はこのまま使えます。"
                      "保守者が使う merge-check と merge は、すべてコミットした後に実行します\n"
                      "uncommitted changes: check accepts them, merge-check and merge do not"))
    try:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import kagiroi_host_ram_release as ram
        directory = ram_dir or os.path.join(os.environ.get("HOME", ""), ".kagiroi/host-ram")
        ledger = ram.read_ledger(directory)
        families = ram.judge(ledger, ram.Host(), int(__import__("time").time() * 1000))
        memory = ram.sysctl("hw.memsize") if sys.platform == "darwin" else None
        budget = int(memory) * ledger["policy"]["budget_permille"] // 1000 if memory and memory.isdigit() else None
        held = ram.held(ledger)
        lost = [family for family in families if family["verdict"] == "lost"]
        if lost:
            found.append(("slow", f"もう動いていない実行が、メモリの予約を{len(lost)}件"
                                  f"（{sum(f['bytes'] for f in lost) >> 30} GiB）残しています。{RAM_TOOL} release-lost で戻せます\n"
                                  "memory is still reserved for runs that ended; the command above releases it"))
        stuck = [family for family in families if family["verdict"] in ("survivors", "unknown")]
        if stuck:
            found.append(("slow", f"メモリの予約が{len(stuck)}件、元の実行が終わった後もプロセスとともに残っています。"
                                  f"{RAM_TOOL} status で確かめられます\n"
                                  "memory is reserved for runs that ended but left processes; the command above lists them"))
        room = "" if budget is None else f"{budget >> 30} GiB のうち "
        waiting = len(ledger.get("managed_waiters") or ())
        level = "slow" if waiting or (budget is not None and held + (12 << 30) > budget) else "info"
        found.append((level, f"この Mac で検査に使うメモリ: {room}{held >> 30} GiB を{len(families)}件の実行が予約中、"
                             f"順番待ちは{waiting}件\nmemory reserved for runs on this Mac"))
    except Exception as error:  # A diagnostic never fails because one source is unreadable.
        found.append(("info", f"メモリの予約の記録は読めませんでした（{type(error).__name__}: {str(error)[:80]}）。"
                              "この Mac で検査をまだ実行していなければ、問題ありません\n"
                              "no record of reserved memory was read; that is normal before the first check"))
    free = shutil.disk_usage(root).free
    low = free < LOW_DISK_BYTES
    found.append(("slow" if low else "info", f"ディスクの空き: {free >> 30} GiB"
                  + (f"。{LOW_DISK_BYTES >> 30} GiB より少ないと、broker が検査を始めません\n"
                     "free disk space, too little to start a check" if low
                     else "\nfree disk space")))
    if not (root / "out/cargo").is_dir():
        found.append(("slow", "まだ何もビルドしていないため、最初の検査は時間がかかります\n"
                              "nothing is built yet, so the first check compiles everything"))
    return found


def prepare_fixed_hello(base, generation, profile, feature, *, storage_features=None, merge_gates=False):
    area = ROOT / "out/review" / profile
    area.mkdir(mode=0o700, parents=True, exist_ok=True)
    attempt = Path(tempfile.mkdtemp(prefix="attempt-", dir=area))
    print(f"{profile} guest: {attempt}", flush=True)
    env = dict(os.environ, HELLO_WORLD_FEATURES=feature, ORCHESTRATOROS_FEATURES="embed-display-kex",
               KAGIROI_FAST_BUILD="1",
               KAGIROI_KERNEL_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
               KAGIROI_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
               KAGIROI_AARCH64_RUN_ORCHESTRATOR="1", KAGIROI_AARCH64_RUN_DISPLAYOS="1",
               KAGIROI_AARCH64_USE_VIRTUAL_TIMER="1", KAGIROI_QEMU_ACCEL="hvf")
    for key in ("DISPLAYOS_FEATURES", "DIAGNOSTICSOS_FEATURES", "STORAGEOS_FEATURES"):
        env.pop(key, None)
    if storage_features is not None:
        env["STORAGEOS_FEATURES"] = storage_features
    build = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64", "build-all"]
    # The broker answers a repeated command of one source with its kept result.
    # The image it built may have been replaced since, so each attempt builds.
    with (attempt / "build.log").open("x") as log:
        flight(f"{profile}-build", 1800, build, ("--artifact-dir", str(attempt / "build")),
               env=env, stdout=log, stderr=subprocess.STDOUT)
    run = attempt / "run"
    wait_seconds = 7200 if merge_gates else 1800
    cmd = [sys.executable, "-I", "-S", "scripts/kagiroi_guest_slot.py", "--wait-secs", str(wait_seconds), "--",
           "--scope", f"{profile}-capture", "--execution-class", "authority-free-local-diagnostic",
           "--timeout-secs", "300", "--", "out/cargo/debug/xtask", "--arch", "aarch64", "run",
           "--no-build", "--headless", "--timeout", "120", "--initial-export-capture-dir", run,
           "--initial-export-hello-probe"]
    logpath = attempt / "capture.log"
    with logpath.open("x") as log:
        subprocess.run(cmd, check=True, env=env, stdout=log, stderr=subprocess.STDOUT)
    owners = [Path(line.split("=", 1)[1]) for line in logpath.read_text().splitlines()
              if line.startswith("evidence=/") and line.endswith("/terminal.json")]
    if len(owners) != 1 or source() != generation:
        raise ValueError(f"{profile} owner or source changed: {attempt}")
    def digest(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()
    witness = dict(attempt=attempt.name, base=revision(ROOT, base), source=generation,
                   terminal=str(owners[0].relative_to(ROOT)), terminal_sha256=digest(owners[0]),
                   capture_sha256=digest(run / "initial-export-capture.json"))
    staged = attempt / "locator.json"
    staged.write_text(json.dumps(witness))
    os.replace(staged, area / (generation.removeprefix("sha256:") + ".json"))

def prepare_guests(args, generation):
    # Only an actual merge preview can narrow the pre-boot work. Direct runs,
    # older plans and controllers without a selector retain the path checks.
    known = {"futex-workspace", "archive-exec", "dawn-shared", "linux-abi", "shelf-trial"}
    requested = known
    if args.merge_preview is not None:
        plan = merge_preview(ROOT, args.merge_preview, generation, args.base, checked_head(ROOT))
        hint = plan.get("guest_preparations")
        if isinstance(hint, list) and all(isinstance(k, str) and k in known for k in hint):
            requested = set(hint)
    if not requested:
        return
    # Keep both sides of moves, as in the Rust impact collector.
    changed = set(git(ROOT, "diff", "--name-only", "--no-renames", "--end-of-options", args.base, "--").splitlines())
    if "futex-workspace" in requested:
        prepare_futex_workspace(args.base, generation, changed, merge_gates=args.merge_gates)
    if "archive-exec" in requested:
        prepare_archive_exec(args.base, generation, changed, merge_gates=args.merge_gates)
    if "dawn-shared" in requested:
        prepare_dawn_shared(args.base, generation, changed)
    if "linux-abi" in requested:
        prepare_linux_abi(args.base, generation, changed)
    if "shelf-trial" in requested and any(p.startswith("apps/shelf/") for p in changed):
        prepare_desktop_witness(args.base, generation, "shelf-trial", "scripts/kagiroi_shelf_trial.py",
                                "Shelf installation and removal")


def prepare_futex_workspace(base, generation, changed, *, merge_gates=False):
    """Collect the disk-backed M0b observation before preparing the standard target."""
    # Both sides of a source move can appear in a diff. Prepare one witness.
    kernel = {"kernel/src/memory/io_copy.rs", "kernel/src/sched/futex_queue.rs",
              "kernel/src/proc/resident_task.rs", "kernel/src/compat/linux/prelude_state.rs"}
    if changed & kernel and "libraryOS/linux_compat/src/server/private_workspace/file.rs" in changed:
        prepare_fixed_hello(base, generation, "futex-workspace", "self-host-m0b-probe",
                            storage_features="self-host-workspace-mount", merge_gates=merge_gates)


# The Linux process library's sources that the fixed archive/exec probe runs.
ARCHIVE_EXEC_LIBRARY = frozenset("libraryOS/linux_libos/src/image/" + name for name in (
    "bootfs.rs", "exec.rs", "clone.rs", "descriptor.rs", "mod.rs", "ids.rs", "procself.rs",
    "refusal.rs", "sandbox.rs"))


def prepare_archive_exec(base, generation, changed, *, merge_gates=False):
    """Collect the ordinary Linux archive/exec observation on an independent boot."""
    owners = {*ARCHIVE_EXEC_LIBRARY,
              "libraryOS/ioos/src/process_image_replacement/public_image.rs",
              "kernel/src/storage/boot_view_runtime.rs",
              "kernel/src/storage/boot_open.rs",
              "kernel/src/compat/linux/boot_view.rs",
              "kernel/src/compat/linux/public_rootfs.rs"}
    orchestrator_probe = {
        "libraryOS/orchestratoros/build.rs",
        "libraryOS/orchestratoros/src/spawn_server/hello_sink_admission.rs",
        "libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs",
    }
    if changed & owners or orchestrator_probe <= changed:
        prepare_fixed_hello(base, generation, "archive-exec", "archive-exec-probe",
                            merge_gates=merge_gates)


def prepare_linux_abi(base, generation, changed):
    """Measure the Linux ARM64 conditions on a desktop image of this source."""
    packages = {"libraryOS/vfs/src/backend.rs", "libraryOS/ioos/src/pkg_mount.rs",
                "libraryOS/ioos/src/pkg_mount/tests.rs", "libraryOS/ioos/src/pkg_store.rs",
                "libraryOS/ioos/src/pkg_store/tests.rs"}
    library = {p for p in changed if p.startswith("libraryOS/linux_libos/")
               and "x86_64" not in p and "wasm32" not in p}
    if not (changed & packages or library - ARCHIVE_EXEC_LIBRARY):
        return
    prepare_desktop_witness(base, generation, "linux-abi", "apps/abi_resolver/live_witness.py",
                            "Linux ARM64 conditions")


def prepare_desktop_witness(base, generation, area_name, program, description):
    """Publish the locator only after the fresh disk trial completes on the original sources."""
    area = ROOT / "out/review" / area_name
    area.mkdir(mode=0o700, parents=True, exist_ok=True)
    attempt = Path(tempfile.mkdtemp(prefix="attempt-", dir=area))
    print(f"{area_name} guest: {attempt}", flush=True)
    command = ["python3", "-I", "-S", "-B", program, "prepare", attempt,
               "--generation", generation]
    log = attempt / "prepare.log"
    with log.open("x") as output:
        result = subprocess.run(command, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=output,
                                stderr=subprocess.STDOUT)
    if result.returncode or source() != generation:
        raise ValueError(f"{description} failed or the source changed ({result.returncode}): {log}")
    witness = dict(attempt=attempt.name, base=revision(ROOT, base), source=generation,
                   witness_sha256=hashlib.sha256((attempt / "witness.json").read_bytes()).hexdigest())
    staged = attempt / "locator.json"
    staged.write_text(json.dumps(witness))
    os.replace(staged, area / (generation.removeprefix("sha256:") + ".json"))


def prepare_dawn_shared(base, generation, changed):
    """Run the fixed PCI device workload before the normal target acquires the guest slot."""
    if not {"abi/src/iommu_control.rs", "apps/wayland_probe_xdg_toplevel/src/main.rs"} <= changed:
        return
    limit = os.environ.get("KAGIROI_DAWN_LIVE_STORAGE_LIMIT_BYTES", "")
    if not limit.isascii() or not limit.isdecimal() or int(limit) <= 3000000000:
        raise ValueError("Dawn shared live verification requires an approved KAGIROI_DAWN_LIVE_STORAGE_LIMIT_BYTES")
    area = ROOT / "out/review/dawn-shared-live"
    area.mkdir(mode=0o700, exist_ok=True)
    attempt = Path(tempfile.mkdtemp(prefix="attempt-", dir=area))
    print(f"Dawn shared-page live verification: {attempt}", flush=True)

    def record(name, command, env=None):
        log = attempt / (name + ".log")
        with log.open("x") as output:
            result = subprocess.run(command, env=env, stdout=output, stderr=subprocess.STDOUT)
        if result.returncode:
            raise ValueError(f"Dawn {name} failed ({result.returncode}): {log}")
        receipts = [Path(line.removeprefix("evidence=")) for line in log.read_text().splitlines()
                    if line.startswith("evidence=/") and line.endswith("/terminal.json")]
        if len(receipts) != 1 or not receipts[0].is_relative_to(ROOT / "out/run/build-broker/owner-artifacts-v2"):
            raise ValueError(f"Dawn {name} owner receipt missing: {log}")
        return receipts[0]

    def host(name, timeout, command, env=None):
        return record(name, [BROKER, "--scope", "dawn-" + name, "--execution-class",
                             "authority-free-local-diagnostic", "--timeout-secs", str(timeout), "--", *command], env)

    host("budget", 100, ["python3", "-B", "scripts/kagiroi_storage_budget.py", "--read-only",
                        "--limit-bytes", limit, "--reserve-bytes", "3000000000", "--artifact-dir", attempt / "budget"])
    env = dict(os.environ, KAGIROI_FAST_BUILD="1", ORCHESTRATOROS_FEATURES="embed-display-kex",
               DIAGNOSTICSOS_FEATURES="", DISPLAYOS_FEATURES="dawn-virgl-shared",
               KAGIROI_KERNEL_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
               KAGIROI_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
               KAGIROI_AARCH64_RUN_ORCHESTRATOR="1", KAGIROI_AARCH64_RUN_DISPLAYOS="1",
               KAGIROI_AARCH64_USE_VIRTUAL_TIMER="1", KAGIROI_QEMU_ACCEL="hvf",
               KAGIROI_FB_MIN_W=str(SEALED_GRAPHICS_DISPLAY[0]),
               KAGIROI_FB_MIN_H=str(SEALED_GRAPHICS_DISPLAY[1]))
    xtask = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64", "dawn-virgl-shared"]
    build = host("graphics-build", 1200, [*xtask, "build", "--artifact-dir", attempt / "build"], env)
    host("seal", 300, [*xtask, "seal", "--build-root", attempt / "build", "--build-terminal", build,
                      "--artifact-dir", attempt / "workload"])
    manifest = attempt / "workload/workload-manifest.json"
    digest = hashlib.sha256(manifest.read_bytes()).hexdigest()
    host("producer", 300, ["cargo", "build", "--package", "xtask", "--bin", "xtask"])
    terminal = record("capture", [sys.executable, "-I", "-S", "scripts/kagiroi_guest_slot.py",
                      "--wait-secs", "1800", "--", "--scope", "dawn-capture", "--execution-class",
                      "qemu-guest-contained", "--timeout-secs", "900", "--", "out/cargo/debug/xtask",
                      "--arch", "aarch64", "dawn-virgl-shared", "capture", "--workload-root",
                      attempt / "workload", "--manifest-sha256", digest, "--evidence-root", attempt / "run"])
    raw = terminal.read_bytes()
    row = json.loads(raw)
    if generation != source() or row["source_generation"] != generation.removeprefix("sha256:"):
        raise ValueError("Dawn source changed during fixed-device verification")
    locator = dict(action="sha256:" + row["action_id"], owner_nonce="sha256:" + row["owner_nonce"],
                   lease_epoch=row["lease_epoch"], terminal_sha256="sha256:" + hashlib.sha256(raw).hexdigest(),
                   source_generation=generation, base=revision(ROOT, base))
    staged = attempt / "locator.json"
    staged.write_text(json.dumps(locator))
    os.replace(staged, area / (generation.removeprefix("sha256:") + ".json"))



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", nargs="?", default="check", choices=["check","merge-check","merge","run","repin","check-pins","metadata","warm","doctor","desktop","host-setup"])
    parser.add_argument("--renderer", choices=["auto", "gpu", "cpu"],
                        help="desktop: who draws; auto takes the GPU when its provider is installed")
    parser.add_argument("--timeout-secs", type=int, metavar="SECONDS",
                        help="desktop: when the broker ends the session (default 14400)")
    parser.add_argument("--res", metavar="WIDTHxHEIGHT",
                        help="desktop: size of the display, for example 1920x1080 (default 3840x2160)")
    parser.add_argument("--start-res", metavar="WIDTHxHEIGHT",
                        help="desktop: follow display changes inside --res, starting at this size")
    parser.add_argument("--scale", metavar="FACTOR",
                        help="desktop: draw text and parts this many times larger: 1, 1.25, 1.5, 1.75, 2, 3 or 4 (default 2 at 4K, 1 otherwise)")
    parser.add_argument("--codex-native-package", metavar="FILE",
                        help="desktop: include the official ARM64 CLI, the editable hello_world and its guest compiler")
    parser.add_argument("--x64-guest", metavar="LABEL",
                        help="desktop: prepare and use an offline x86-64 console collection")
    parser.add_argument("--cpp-guest", action="store_true",
                        help="desktop: prepare and use the offline GCC C++20 desktop")
    parser.add_argument("--prepare-only", action="store_true",
                        help="desktop: prepare the selected image without booting")
    parser.add_argument("--watch", nargs="*", metavar="WHAT",
                        help="desktop: build what is saved and send it to the desktop while it runs: desktop, "
                             "kernel or package folders (the first two when nothing is named)")
    parser.add_argument("--workbench", metavar="127.0.0.1:PORT",
                        help="desktop: show what this Mac's work server recorded (display only, one way)")
    parser.add_argument("--candidate-checkout", help="clean independent checkout to verify and merge")
    parser.add_argument("--destination-checkout", type=Path,
                        help="merge into a separate master using the committed candidate's launcher")
    parser.add_argument("--verifier-checkout", type=Path, help="前回の SwiftPM 出力がある検査専用レーン")
    parser.add_argument("--verifier-owner", help="検査専用レーンの所有者")
    parser.add_argument("--base", help="include committed changes since this Git revision")
    parser.add_argument("--exhaustive", action="store_true",
                        help="merge-check: run the complete local gate set whatever the change is")
    parser.add_argument("--with-live", action="store_true", help="verify a merge candidate including its required guest scenarios")
    parser.add_argument("--local-merge-warnings", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--merge-preview", help=argparse.SUPPRESS)
    parser.add_argument("--merge-gates", action="store_true", help="use the merge gate inventory in a live development cycle")
    parser.add_argument("--ensure-target",action="store_true",help="let the canonical live phase provision its persistent target")
    parser.add_argument("--reserve-guest-first", action="store_true",
                        help="in a live cycle, allow up to two hours to acquire the VM slot before running gates")
    if sys.argv[1:2] == ["desktop"]:
        # Its help lists what the desktop takes and nothing else.
        parser.prog = "dev.py desktop"
        parser.description = "macOS の QEMU でデスクトップを起動します。Build the OS and start its desktop in a QEMU window."
        for option in parser._actions:
            if option.dest != "help":
                marked = (option.help or "").partition("desktop: ")
                option.help = argparse.SUPPRESS if marked[0] or not marked[1] else marked[2]
    args = parser.parse_args()
    if args.merge_preview is not None and not (args.action == "run" and args.ensure_target and args.merge_gates):
        parser.error("--merge-preview requires run --ensure-target --merge-gates")
    if args.destination_checkout is not None and args.action != "merge":
        parser.error("--destination-checkout requires merge")
    if (bool(args.verifier_checkout) != bool(args.verifier_owner)
            or (args.verifier_checkout and args.action not in {"merge", "merge-check"})):
        parser.error("--verifier-checkout and --verifier-owner require merge-check or merge")
    if args.base is None:
        args.base = "master" if args.action == "merge-check" else "HEAD"
    if args.with_live and (args.action != "merge-check" or args.exhaustive):
        parser.error("--with-live requires merge-check without --exhaustive")
    if args.merge_gates and (args.action != "run" or not args.ensure_target):
        parser.error("--merge-gates requires run --ensure-target")
    if args.local_merge_warnings and not args.merge_gates:
        parser.error("--local-merge-warnings requires run --merge-gates --ensure-target")
    if args.reserve_guest_first and not (args.action == "merge" or args.with_live
                                         or (args.action == "run" and args.ensure_target)):
        parser.error("--reserve-guest-first requires merge, merge-check --with-live or run --ensure-target")
    if args.action == "desktop":
        if (args.base != "HEAD" or args.candidate_checkout or args.ensure_target or args.exhaustive
                or (args.timeout_secs is not None and args.timeout_secs <= 0)):
            parser.error("desktop takes display options, --timeout-secs, --watch, --workbench, --codex-native-package, --prepare-only, --cpp-guest and --x64-guest only")
        if (args.cpp_guest or args.x64_guest is not None or args.prepare_only) and (args.workbench is not None or args.codex_native_package is not None):
            parser.error("desktop image preparation requires the offline desktop")
        if args.prepare_only and any(a is not None for a in (args.renderer, args.res, args.start_res,
                                                              args.scale, args.timeout_secs, args.watch)):
            parser.error("desktop --prepare-only takes only --cpp-guest and --x64-guest")
        for flag, size in (("--res", args.res), ("--start-res", args.start_res)):
            if size is not None and not re.fullmatch(r"[1-9][0-9]{2,4}x[1-9][0-9]{2,4}", size):
                parser.error(f"{flag} takes WIDTHxHEIGHT, for example 1920x1080")
        if args.scale is not None and not re.fullmatch(r"1(\.(0|00|25|5|50|75))?|[234](\.(0|00))?", args.scale):
            parser.error("--scale takes 1, 1.25, 1.5, 1.75, 2, 3 or 4")
        server = workbench_server_here()
        if server is not None:
            print(SERVER_HOLDS_BROKER.format(pid=server), file=sys.stderr)
            return 75
        try:
            if args.cpp_guest or args.x64_guest is not None or args.prepare_only:
                prepare_desktop_image(args.cpp_guest, args.x64_guest)
                if args.prepare_only:
                    return 0
            watch = None if args.watch is None else watched(args.watch)
            prepare_updates()
            desktop(args.renderer or "auto", args.timeout_secs or 14400, args.workbench,
                    args.codex_native_package, args.res, args.start_res, args.scale, args.cpp_guest,
                    args.x64_guest, watch)
        except (OSError, ValueError) as error:
            print(f"デスクトップを起動できませんでした: {error}\nThe desktop did not start.", file=sys.stderr)
            return 1
        except subprocess.CalledProcessError as error:
            return error.returncode
        return 0
    if (args.renderer or args.res or args.start_res or args.scale or args.timeout_secs is not None
            or args.watch is not None or args.workbench or args.codex_native_package or args.cpp_guest or args.x64_guest is not None
            or args.prepare_only):
        parser.error("--renderer, --res, --start-res, --scale, --timeout-secs, --watch, --workbench, --codex-native-package, --prepare-only, --cpp-guest and --x64-guest are for desktop")
    if args.action == "host-setup":
        if args.base != "HEAD" or args.candidate_checkout or args.ensure_target or args.exhaustive:
            parser.error("host-setup takes no option")
        try:
            print(create_host_admission())
        except (OSError, ValueError) as error:
            print(f"{error}\nThe memory setting for check and run was not created.", file=sys.stderr)
            return 1
        return 0
    if args.action == "doctor":
        if args.base != "HEAD" or args.candidate_checkout or args.ensure_target or args.exhaustive:
            parser.error("doctor takes no option")
        findings = doctor()
        for level, text in findings:
            print(f"{level:<5} " + text.replace("\n", "\n      "))
        stopped = any(level == "stop" for level, _ in findings)
        print("stop の項目を直すまで、検査を実行できません。\nA check cannot run here until the stop items are fixed."
              if stopped else "検査を実行できます。\nNothing stops a check here.")
        return 1 if stopped else 0
    if args.action == "warm":
        if args.base != "HEAD" or args.candidate_checkout or args.ensure_target or args.exhaustive:
            parser.error("warm takes no option")
        try:
            warm()
        except subprocess.CalledProcessError as error:
            return error.returncode
        return 0
    if args.ensure_target and args.action != "run":
        parser.error("--ensure-target requires run")
    if args.exhaustive and args.action != "merge-check":
        parser.error("--exhaustive requires merge-check")
    if args.action in {"check", "merge-check", "merge"}:
        try:
            if args.action == "merge":
                if not args.candidate_checkout or args.base != "HEAD":
                    parser.error("merge requires --candidate-checkout and uses the current master as base")
                destination = ROOT
                if args.destination_checkout is not None:
                    if Path(args.candidate_checkout).resolve(strict=True) != ROOT:
                        raise ValueError("--destination-checkout requires the candidate's own launcher")
                    destination = args.destination_checkout.resolve(strict=True)
                    if git(destination, "rev-parse", "--show-toplevel") != str(destination):
                        raise ValueError("merge destination must be a checkout root")
                    checked_head(ROOT)
                if args.verifier_checkout:
                    if (destination in (args.verifier_checkout.resolve(), Path(args.candidate_checkout).resolve())
                            or git(destination, "branch", "--show-current") != "master"):
                        raise ValueError("統合先の master と、別の候補・検査専用レーンが必要です")
                    with prepared_verifier(args.candidate_checkout, args.verifier_checkout, args.verifier_owner,
                                           checked_head(destination)) as (verifier, _, base):
                        merge_candidate(verifier, destination=destination, original=args.candidate_checkout,
                                        expected_base=base,
                                        reserve_guest_first=args.reserve_guest_first)
                else:
                    merge_candidate(args.candidate_checkout, destination=destination,
                                    reserve_guest_first=args.reserve_guest_first)
            else:
                if args.candidate_checkout:
                    parser.error("--candidate-checkout requires merge")
                live_option = ({"include_live": True, "reserve_guest_first": args.reserve_guest_first}
                               if args.with_live else {})
                stage = "development" if args.action == "check" else "merge"
                stage = "exhaustive" if args.exhaustive else stage
                if args.verifier_checkout:
                    with prepared_verifier(ROOT, args.verifier_checkout, args.verifier_owner, args.base) as (verifier, _, base):
                        staged_check(stage, base, verifier, **live_option)
                else:
                    staged_check(stage, args.base, **live_option)
            return 0
        except (ValueError, KeyError, OSError, RuntimeError, subprocess.CalledProcessError) as error:
            print(error, file=sys.stderr)
            return getattr(error, "returncode", 1)
    if args.candidate_checkout:
        parser.error("--candidate-checkout requires merge")
    os.chdir(ROOT)
    AREA.mkdir(parents=True,exist_ok=True)
    with (AREA / ".cycle-prepare.lock").open("a") as guard:
        fcntl.flock(guard,fcntl.LOCK_EX)
        if args.action == "run" and (problem := interrupted_cycle(ROOT)):
            print(problem, file=sys.stderr)
            return 78
        try:
            generation = source()
        except (OSError, SourceGenerationError) as error:
            print(error, file=sys.stderr)
            return getattr(error, "returncode", 1)
        archive = Path(tempfile.mkdtemp(prefix="metadata-",dir=AREA))
        try:
            capture("boundary-policy-v2-cargo-metadata","cargo-metadata",[],archive)
            if source() != generation:
                raise ValueError("source changed during capture")
            if args.action in {"repin", "check-pins"}:
                repin(generation, check_only=args.action == "check-pins")
            if args.action == "run":
                command = ["cargo","run","--package","xtask","--","dev","--changed","--base",args.base,
                           *(["--merge-gates"] if args.merge_gates else []),
                           *(["--local-merge-warnings"] if args.local_merge_warnings else []),
                           *(["--ensure-target"] if args.ensure_target else [])]
                if args.ensure_target:
                    prepare_guests(args, generation)
                    slot_options = (["--wait-secs", "7200"] if args.reserve_guest_first
                                    else ["--defer-live", "--wait-secs", "1800"])
                    subprocess.run([sys.executable,"-I","-S","scripts/kagiroi_guest_slot.py",*slot_options,"--","--scope","dev-cycle",
                                    "--execution-class","authority-free-local-diagnostic","--timeout-secs",str(LIVE_CYCLE_TIMEOUT_SECS),"--",*command],check=True)
                else:
                    flight("dev-cycle",1800,command)
        except (ValueError,subprocess.CalledProcessError) as error:
            print(f"{error}\nCapture logs: {archive}",file=sys.stderr)
            return getattr(error,"returncode",1)
    return 0


if __name__=="__main__":
    sys.exit(main())
