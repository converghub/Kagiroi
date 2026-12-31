"""Hermetic regression of the decision, with small files and fixed browser event fixtures.

The real browser capture remains an independent per-generation diagnostic.
"""
import base64
import copy
import gzip
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from uuid import UUID

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
VERIFY = runpy.run_path(str(ROOT / "scripts/kagiroi_browser_full_boot.py"))["verify"]
EXERCISE = runpy.run_path(str(HERE / "full-boot-negative.py"))["exercise"]
FLAGS = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}
HELLO = "Hello from Kagiroi User Space!\n"

# The order, fields, rights and unit associations of an observed healthy boot.
TRACE = [
    {"seq": 1, "step": "handover", "first_unit": 1, "root_resource": "0xe0000001", "root_rights": 63},
    {"seq": 2, "step": "requested", "service": "storage", "unit": 4102, "rights": 2},
    {"seq": 3, "step": "started", "service": "storage", "unit": 4102},
    {"seq": 4, "step": "requested", "service": "display.core", "unit": 4103, "rights": 2},
    {"seq": 5, "step": "started", "service": "display.core", "unit": 4103},
    {"seq": 6, "step": "requested", "service": "display.interactive", "unit": 4104, "rights": 2},
    {"seq": 7, "step": "milestone", "name": "storage_mounted"},
    {"seq": 8, "step": "started", "service": "display.interactive", "unit": 4104},
    {"seq": 9, "step": "requested", "service": "wayland.session", "unit": 4105, "rights": 2},
    {"seq": 10, "step": "session_client", "app": "wayland_probe_xdg_toplevel", "unit": 4107, "rights": 1},
    {"seq": 11, "step": "started", "service": "wayland.session", "unit": 4105},
    {"seq": 12, "step": "milestone", "name": "wayland_window_mapped"},
    {"seq": 13, "step": "session_client_ended", "unit": 4107, "outcome": 0},
    {"seq": 14, "step": "requested", "service": "diagnostics", "unit": 8203, "rights": 2},
    {"seq": 15, "step": "started", "service": "diagnostics", "unit": 8203},
    {"seq": 16, "step": "requested", "service": "network", "unit": 4108, "rights": 2},
    {"seq": 17, "step": "started", "service": "network", "unit": 4108},
    {"seq": 18, "step": "first_app", "app": "hello_world", "unit": 4109, "rights": 1},
    {"seq": 19, "step": "first_app_ended", "unit": 4109, "outcome": 0},
]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def write_json(path, data):
    path.write_text(json.dumps(data) + "\n")


def fixture(base):
    directory, evidence = base / "site", base / "evidence"
    directory.mkdir()
    evidence.mkdir()
    stage = directory / "new"
    (stage / "system").mkdir(parents=True)
    objects = {"kernel": ("kagiroi_kernel", "kernel_entry"), "orchestrator": ("orchestratoros", "boot"),
               "recovery": ("orchestratoros_recovery", "boot"), "display": ("displayos", "render"),
               "storage": ("storageos", "open_session"), "network": ("networkos", "udp_bind"),
               "diagnostics": ("diagnosticsos", "app_transition"), "window": ("wayland_probe_xdg_toplevel", "_start"),
               "hello": ("hello_world", "_start")}
    modules = {"programs": {}, "linux_userland": False}
    targets = []
    names = {}
    for role, (image, entry) in objects.items():
        # A complete small Wasm module with a single uniquely named custom section.
        label = image.encode()
        body = b"\0asm\1\0\0\0\0" + bytes([len(label) + 1, len(label)]) + label
        path = "system/" + image + ".wasm" if entry == "_start" or role == "recovery" else role + ".wasm"
        (stage / path).write_bytes(body)
        description = {"integrity": "sha256-" + base64.b64encode(bytes.fromhex(sha(body))).decode(), "size": len(body)}
        targets.append({"image": image, "entry": entry, "state": "compiled_with_entry", "module": description})
        transport = dict(description)
        if entry == "_start":
            modules["programs"][image] = transport
        else:
            modules[role] = transport
        if role in ("display", "hello"):
            zipped = gzip.compress(body, mtime=0)
            (stage / (path + ".pack")).write_bytes(zipped)
            transport["gzip"] = {"integrity": "sha256-" + base64.b64encode(bytes.fromhex(sha(zipped))).decode(),
                                 "size": len(zipped)}
        names[role] = path
    source = {"source_generation": "sha256:" + sha(b"fixture source"), "source_revision": "1" * 40}
    write_json(stage / "system.json", {**source, "targets": targets, "compiled_all": True, "full_boot_verified": False})
    write_json(stage / "modules.json", modules)
    workers = {"display.mjs": "display", "storage.mjs": "storage", "native-worker.mjs": "hello", "linux/worker.mjs": "network"}
    for name in workers:
        (stage / name).parent.mkdir(exist_ok=True)
        (stage / name).write_text("// fixture " + name)
    inventory = {p.relative_to(stage).as_posix(): sha(p.read_bytes()) for p in stage.rglob("*") if p.is_file()}
    write_json(stage / "assets.json", inventory)
    generation = sha((stage / "assets.json").read_bytes())
    sealed = directory / generation
    stage.rename(sealed)
    entry = ('<meta http-equiv="refresh" content="0;url=./' + generation + '/">').encode()
    (directory / "index.html").write_bytes(entry)
    received = [{"path": "/", "sha256": sha(entry), "bytes": len(entry)}]
    binding = {**source, "generation": generation}
    rows = [{"file": k, "bytes": (sealed / k).stat().st_size, "sha256": v} for k, v in inventory.items()]

    def boot(mode, serial, app):
        return {**FLAGS, "schema": "kagiroi.boot_record.v1", "page": {
                    "generation": generation, "mode": mode, "kernel_boot": str(UUID(int=serial)),
                    "workers_created": ["storage", "display"], "workers_live": 2, "halted": None, "reclaimed": None},
                "operable": True, "failed_stage": None, "units_live": 7, "replies_pending": 0,
                "steps": copy.deepcopy(TRACE if app else TRACE[:-2])}

    for e, engine in enumerate(("chromium", "webkit"), 1):
        browser = {"engine": engine, "version": "fixture"}
        saved = [str(UUID(int=100 * e + k)) for k in range(4)]
        public = {**FLAGS, "schema": "kagiroi.public_candidate_run.v1", "result": "passed", "browser": browser,
                  "bundle": {**binding, "entry_sha256": sha(entry), "linux_userland": False, "full_boot_verified": False,
                             "read_after_verification": {k: inventory[k] for k in ("system.json", "modules.json")}},
                  "memo": {"read_back_by_next_boot": True, "unsaved_draft_restored": True, "late_save": {"replaced_content": False},
                           "responses_outside_inventory": 0, "refused_requests": [], "kernel_boots": saved,
                           "boot_attempts": [{"id": v} for v in saved], "public_entry_responses": received * 4}}
        runtime = {**FLAGS, "schema": "kagiroi.browser_full_boot_observation.v1", "browser": browser, "modes": {}}
        for i, mode in enumerate(("normal", "recovery")):
            compiler = names["orchestrator" if i == 0 else "recovery"]
            used = [names[k] for k in ("kernel", "storage", "display", "network", "diagnostics", "hello", "window")] + [compiler]
            public[mode] = {"mode": mode, "public_entry_responses": received if not i else [],
                            "responses_outside_inventory": 0, "refused_requests": [], "fetched": rows,
                            "compat": {n: {"requested": False, "fetched": False} for n in
                                       ("emulator", "translator", "translator_jit", "linux_rootfs")},
                            "wasm_compiled": used, "wasm_digests": [{"file": n, "sha256": inventory[n]} for n in used],
                            "workers_created": list(workers), "wasm_instantiated_in_page": [names["kernel"], compiler, names["diagnostics"]],
                            "wasm_handed_to_worker": [{"worker": n, "module": names[k]} for n, k in workers.items()] +
                                                     [{"worker": "native-worker.mjs", "module": names["window"]}],
                            "apps": [{"name": "hello_world", "output": HELLO, "exit": 0}], "boot_record": boot(mode, e * 10 + i * 2, True)}
            runtime["modes"][mode] = {"binding": {**binding, "system_sha256": inventory["system.json"]},
                                      "before": boot(mode, e * 10 + i * 2 + 1, False), "after": boot(mode, e * 10 + i * 2 + 1, True),
                                      "program": "hello_world", "stdout": HELLO, "exit": 0}
        write_json(evidence / (engine + ".candidate.json"), public)
        write_json(evidence / (engine + ".runtime.json"), runtime)
    return directory, evidence, source


def check_verifier():
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        directory, evidence, source = fixture(base)
        snapshot = base / "snapshot"
        snapshot.mkdir()
        verdict = VERIFY(directory, evidence, source["source_generation"], snapshot)
        assert verdict["full_boot_verified"], verdict
        assert VERIFY(snapshot, evidence, source["source_generation"]) == verdict
        assert len(EXERCISE(directory, evidence)) >= 52
        command = [sys.executable, "-I", "-S", ROOT / "scripts/serve_dawn_web.py", "--directory", directory,
                   "--full-boot-evidence", evidence, "--expected-source-generation", "sha256:" + "0" * 64]
        refused = subprocess.run(command, capture_output=True, text=True, timeout=10)
        assert refused.returncode != 0 and json.loads(refused.stdout)["full_boot_verified"] is False


def check_scripts():
    subprocess.run(["node", "--test", HERE / "public-candidate-checks.test.mjs"], check=True)
    for entry in ("public-candidate.mjs", "full-boot-witness.mjs"):
        subprocess.run(["node", "--check", HERE / entry], check=True)


if __name__ == "__main__":
    check_verifier()
    check_scripts()
