"""Verify a packaged browser generation against two independent browser observations per engine."""
import argparse
import base64
import gzip
import hashlib
import json
from functools import partial
from html.parser import HTMLParser
from pathlib import Path
import re
import subprocess
import sys
from threading import Thread
import runpy
from uuid import UUID
import zlib

ENGINES = ("chromium", "webkit")
MODES = ("normal", "recovery")
SERVICES = ("storage", "display.core", "display.interactive", "wayland.session", "diagnostics", "network")
HELLO = "Hello from Kagiroi User Space!\n"
HEX = re.compile(r"[0-9a-f]{64}")
DIAGNOSTIC = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}


def need(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read(path):
    raw = path.read_bytes()
    return json.loads(raw, object_pairs_hook=unique_fields), sha(raw)


def unique_fields(pairs):
    result = {}
    for name, value in pairs:
        need(name not in result, "duplicate JSON key " + name)
        result[name] = value
    return result


class Entry(HTMLParser):
    def __init__(self):
        super().__init__()
        self.refresh = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "meta" and (attrs.get("http-equiv") or "").lower() == "refresh":
            self.refresh.append(attrs.get("content") or "")


# Derive paths from the boot contract, never from a path in the bundle.
BOOT_IMAGES = {
    "kernel": "kagiroi_kernel", "orchestrator": "orchestratoros", "recovery": "orchestratoros_recovery",
    "storage": "storageos", "display": "displayos", "network": "networkos", "diagnostics": "diagnosticsos",
    "linux": "linux_compat_guest", "policy": "wasm_policy_sched",
}
BOOT_PATHS = {image: role + ".wasm" for role, image in BOOT_IMAGES.items() if role not in ("policy", "recovery")}


def packaged_path(image):
    return BOOT_PATHS.get(image, "system/" + image + ".wasm")


def build_objects(system, modules, assets, sizes, directory):
    """Tie both the bytes served and their transport descriptors to the build inventory."""
    def description_of(name):
        return {"integrity": "sha256-" + base64.b64encode(bytes.fromhex(assets[name])).decode("ascii"),
                "size": sizes[name]}

    def served_as(name, descriptor, raw):
        need(all(descriptor[k] == v for k, v in raw.items()), "served module differs from build object: " + name)
        if "gzip" not in descriptor:
            return
        packed = name + ".pack"
        need(all(descriptor["gzip"][k] == v for k, v in description_of(packed).items()),
             "gzip description differs for " + packed)
        digest = hashlib.sha256()
        remaining = sizes[name]
        try:
            with gzip.open(directory / packed, "rb") as stream:
                while remaining:
                    block = stream.read(min(64 * 1024, remaining))
                    if not block:
                        break
                    remaining -= len(block)
                    digest.update(block)
                same = remaining == 0 and not stream.read(1) and digest.hexdigest() == assets[name]
        except (OSError, EOFError, zlib.error) as error:
            raise ValueError("invalid gzip file " + packed) from error
        need(same, "gzip does not expand to its build bytes: " + packed)

    targets = {}
    programs = {}
    for item in system["targets"]:
        image = item["image"]
        need(isinstance(image, str) and re.fullmatch(r"[a-z0-9_]+", image) and image not in targets
             and item["state"] == "compiled_with_entry" and item["entry"], "ambiguous or incomplete build target")
        path = packaged_path(image)
        if image in BOOT_PATHS:
            need("system/" + image + ".wasm" not in assets and item["entry"] != "_start",
                 "ambiguous boot image: " + image)
            need(item["module"] == description_of(path), "served module differs from build object: " + image)
        else:
            need(item["module"] == description_of(path), "build object differs for " + image)
        targets[image] = (path, item["module"])
        if item["entry"] == "_start":
            programs[image] = item["module"]
    need(set(modules["programs"]) == set(programs) and {"hello_world", "wayland_probe_xdg_toplevel"} <= programs.keys(),
         "packaged apps differ from the build inventory")
    for image, expected in programs.items():
        served_as(targets[image][0], modules["programs"][image], expected)
    for role, image in BOOT_IMAGES.items():
        if role in ("linux", "policy") and role not in modules and image not in targets:
            continue
        path, expected = targets[image]
        served_as(path, modules[role], expected)
    return len(targets)


def package(directory, snapshot):
    directory = directory.resolve()
    public_entry = directory / "index.html"
    need(public_entry.resolve() == public_entry, "indirect public entry")
    entry_bytes = public_entry.read_bytes()
    entry = Entry()
    entry.feed(entry_bytes.decode("utf-8"))
    need(len(entry.refresh) == 1, "missing or ambiguous public entry")
    m = re.fullmatch(r"0;url=\./([0-9a-f]{64})/", entry.refresh[0], re.I)
    need(m, "public entry does not lead to an immutable generation")
    generation = m[1]
    root = directory.resolve() / generation
    need(root.resolve() == root, "indirect generation directory")
    inventory = root / "assets.json"
    need(inventory.resolve() == inventory, "indirect assets.json")
    raw = inventory.read_bytes()
    need(sha(raw) == generation, "inventory differs from the public generation")
    assets = json.loads(raw, object_pairs_hook=unique_fields)
    sizes = {"assets.json": len(raw)}
    if snapshot:
        (snapshot / generation).mkdir()
        (snapshot / "index.html").write_bytes(entry_bytes)
        (snapshot / generation / "assets.json").write_bytes(raw)
    for name, expected in assets.items():
        need(isinstance(name, str) and all(s not in ("", ".", "..") for s in name.split("/"))
             and not Path(name).is_absolute() and HEX.fullmatch(expected), "invalid inventory row")
        path = root / name
        need(path.resolve() == path and path.is_file(), "missing or indirect file " + name)
        data = path.read_bytes()
        need(sha(data) == expected, "package bytes differ for " + name)
        sizes[name] = len(data)
        if snapshot:
            saved = snapshot / generation / name
            saved.parent.mkdir(parents=True, exist_ok=True)
            saved.write_bytes(data)
    need("assets.json" not in assets, "inventory cannot hash itself")
    system, actual = read(root / "system.json")
    need(assets["system.json"] == actual, "unbound system.json")
    modules, actual = read(root / "modules.json")
    need(assets["modules.json"] == actual and modules["linux_userland"] is False, "not the lite package")
    need(system["compiled_all"] is True and system["full_boot_verified"] is False, "unexpected build manifest")
    need(re.fullmatch(r"[0-9a-f]{40}", system["source_revision"]) and
         re.fullmatch(r"sha256:[0-9a-f]{64}", system["source_generation"]), "incomplete source identity")
    identity = {"generation": generation, "source_revision": system["source_revision"],
                "source_generation": system["source_generation"]}
    return identity, {**assets, "assets.json": generation}, sizes, (sha(entry_bytes), len(entry_bytes)), build_objects(system, modules, assets, sizes, snapshot / generation if snapshot else root)


def diagnostic(record):
    need(record["role"] == DIAGNOSTIC["role"] and record["acceptance_eligible"] is False
         and record["release_proof"] is False, "wrong evidence class")


def boot(record, generation, mode, with_app):
    diagnostic(record)
    page = record["page"]
    need(record["schema"] == "kagiroi.boot_record.v1" and page["generation"] == generation
         and page["mode"] == mode and record["failed_stage"] is None and record["operable"] is True
         and record["units_live"] == 7 and type(record["replies_pending"]) is int and record["replies_pending"] >= 0
         and page["halted"] is None
         and page["reclaimed"] is None and page["workers_created"] == ["storage", "display"]
         and page["workers_live"] == 2, "incomplete or failed " + mode + " boot")
    need(str(UUID(page["kernel_boot"])) == page["kernel_boot"], "invalid boot ID")
    steps = record["steps"]
    wanted = [("handover", None)]
    for service in SERVICES:
        wanted.append(("requested", service))
        if service == "display.interactive":
            wanted.append(("milestone", "storage_mounted"))
        if service == "wayland.session":
            wanted.append(("session_client", "wayland_probe_xdg_toplevel"))
        wanted.append(("started", service))
        if service == "wayland.session":
            wanted += [("milestone", "wayland_window_mapped"), ("session_client_ended", None)]
    if with_app:
        wanted += [("first_app", "hello_world"), ("first_app_ended", None)]
    need([(s["step"], s.get("service") or s.get("name") or s.get("app")) for s in steps] == wanted
         and [s["seq"] for s in steps] == list(range(1, len(steps) + 1)), "wrong boot sequence")
    need(steps[0]["first_unit"] == 1 and steps[0]["root_resource"] == "0xe0000001" and
         steps[0]["root_rights"] == 63, "kernel handover did not supply the root")
    units = {}
    for s in steps:
        k = s["step"]
        if k in ("requested", "session_client", "first_app"):
            owner = s["service"] if k == "requested" else k
            u = s["unit"]
            need(type(u) is int and 0 < u <= 0xffffffff and u >> 12 and u & 0xfff >= 6
                 and u not in units.values() and s["rights"] == (2 if k == "requested" else 1),
                 "missing, reused or wrongly authorized unit")
            units[owner] = u
        elif k == "started":
            need(s["unit"] == units[s["service"]], "service started with a different unit")
        elif k in ("session_client_ended", "first_app_ended"):
            need(s["unit"] == units[k.removesuffix("_ended")] and type(s["outcome"]) is int
                 and s["outcome"] == 0, "application failed or ended under another unit")
    return page["kernel_boot"]


def public_entries(rows, entry, minimum):
    need(len(rows) >= minimum and all(r["sha256"] == entry[0] and r["bytes"] == entry[1] for r in rows),
         "public entry was not identified byte for byte")


def candidate_mode(row, ident, assets, sizes, mode, entry):
    public_entries(row["public_entry_responses"], entry, 1 if mode == "normal" else 0)
    need(row["mode"] == mode and row["responses_outside_inventory"] == 0 and row["refused_requests"] == [],
         "candidate network was not confined")
    need(all(v["requested"] is False and v["fetched"] is False for v in row["compat"].values())
         and set(row["compat"]) == {"emulator", "translator", "translator_jit", "linux_rootfs"},
         "compatibility payload requested")
    fetched = set()
    for item in row["fetched"]:
        name = item["file"]
        need(name in assets and item["sha256"] == assets[name] and item["bytes"] == sizes[name],
             "candidate received wrong bytes for " + name)
        fetched.add(name)
    orchestrator = "orchestrator.wasm" if mode == "normal" else "system/orchestratoros_recovery.wasm"
    other = "system/orchestratoros_recovery.wasm" if mode == "normal" else "orchestrator.wasm"
    workers = {("display.mjs", "display.wasm"), ("storage.mjs", "storage.wasm"),
               ("linux/worker.mjs", "network.wasm"), ("native-worker.mjs", "system/wayland_probe_xdg_toplevel.wasm"),
               ("native-worker.mjs", "system/hello_world.wasm")}
    gate_modules = {"kernel.wasm", orchestrator, "diagnostics.wasm"} | {m for _, m in workers}
    digests = row["wasm_digests"]
    need({r["file"] for r in digests} == set(row["wasm_compiled"]) and
         all(assets[r["file"]] == r["sha256"] for r in digests), "compiled Wasm bytes differ from package")
    need(all(n in assets for n in row["wasm_compiled"] + row["workers_created"])
         and set(row["wasm_instantiated_in_page"]) <= set(row["wasm_compiled"])
         and all(p["module"] in row["wasm_compiled"] and p["worker"] in row["workers_created"]
                 for p in row["wasm_handed_to_worker"]), "unknown compiled module or worker")
    need(gate_modules <= set(row["wasm_compiled"]) and other not in row["wasm_compiled"]
         and all(m in fetched or m + ".pack" in fetched for m in gate_modules)
         and {"kernel.wasm", orchestrator, "diagnostics.wasm"} <= set(row["wasm_instantiated_in_page"])
         and workers <= {(x["worker"], x["module"]) for x in row["wasm_handed_to_worker"]}
         and {w for w, _ in workers} <= set(row["workers_created"]), "missing or contradictory Wasm execution")
    instances = row["wasm_instantiated_in_page"]
    need(instances.index("kernel.wasm") < instances.index(orchestrator),
         "orchestrator instantiated before the kernel")
    need(row["apps"][0] == {"name": "hello_world", "output": HELLO, "exit": 0}, "candidate first app failed")
    return boot(row["boot_record"], ident["generation"], mode, True)


def verify(directory, evidence, expected_source=None, snapshot=None):
    result = {"schema": "kagiroi.browser_full_boot_verdict.v1", **DIAGNOSTIC, "full_boot_verified": False}
    try:
        identity, assets, sizes, entry, count = package(directory, snapshot)
        result.update(identity, verified_build_targets=count)
        if expected_source is not None:
            need(identity["source_generation"] == expected_source, "package source differs from the requested source")
        observations, boot_ids = {}, set()
        for engine in ENGINES:
            candidate, candidate_sha = read(evidence / (engine + ".candidate.json"))
            runtime, runtime_sha = read(evidence / (engine + ".runtime.json"))
            diagnostic(candidate)
            diagnostic(runtime)
            need(candidate["schema"] == "kagiroi.public_candidate_run.v1" and candidate["result"] == "passed" and
                 runtime["schema"] == "kagiroi.browser_full_boot_observation.v1", "candidate or witness did not pass")
            need(runtime["browser"] == candidate["browser"] and runtime["browser"]["engine"] == engine and
                 isinstance(runtime["browser"]["version"], str) and runtime["browser"]["version"], "wrong browser")
            need(set(runtime["modes"]) == set(MODES), "missing or unexpected boot mode")
            bound = candidate["bundle"]
            need(all(bound[k] == v for k, v in identity.items()) and bound["entry_sha256"] == entry[0] and bound["linux_userland"] is False and
                 bound["full_boot_verified"] is False and bound["read_after_verification"] ==
                 {f: assets[f] for f in ("system.json", "modules.json")}, "different candidate source or generation")
            memo = candidate["memo"]
            need(memo["read_back_by_next_boot"] is True and memo["unsaved_draft_restored"] is True
                 and memo["late_save"]["replaced_content"] is False
                 and memo["responses_outside_inventory"] == 0 and memo["refused_requests"] == []
                 and len(set(memo["kernel_boots"])) == 4, "memo did not pass")
            attempts = memo["boot_attempts"]
            need(len({v["id"] for v in attempts}) == len(attempts) and
                 set(memo["kernel_boots"]) <= {v["id"] for v in attempts}, "incomplete memo boot attempts")
            public_entries(memo["public_entry_responses"], entry, len(attempts))
            observed_boots = {}
            for mode in MODES:
                a = candidate_mode(candidate[mode], identity, assets, sizes, mode, entry)
                witness = runtime["modes"][mode]
                need(all(witness["binding"][k] == v for k, v in identity.items()) and
                     witness["binding"]["system_sha256"] == assets["system.json"], "different runtime source or generation")
                before, after = witness["before"], witness["after"]
                b = boot(before, identity["generation"], mode, False)
                need(boot(after, identity["generation"], mode, True) == b and before["steps"] == after["steps"][:-2]
                     and witness["program"] == "hello_world" and witness["stdout"] == HELLO
                     and type(witness["exit"]) is int and witness["exit"] == 0, "unbound first application outcome")
                need(a != b and a not in boot_ids and b not in boot_ids, "boot observation replayed")
                boot_ids.update((a, b))
                observed_boots[mode] = {"candidate_boot": a, "independent_boot": b,
                                        "first_app_unit": after["steps"][-1]["unit"],
                                        "system_replies_at_observation": after["replies_pending"]}
            observations[engine] = {"browser": runtime["browser"], "candidate_sha256": candidate_sha,
                                    "runtime_sha256": runtime_sha, "boots": observed_boots}
        result.update(full_boot_verified=True, observations=observations)
    except (KeyError, IndexError, TypeError, ValueError, OSError, AttributeError) as error:
        result["reason"] = str(error) or type(error).__name__
    return result


def capture(directory, evidence):
    """Collect fresh candidate and uninstrumented witnesses at a private loopback origin."""
    root = Path(__file__).resolve().parents[1]
    programs = root / "web/dawn-wasm/tests"
    evidence.mkdir(parents=True, exist_ok=False)
    api = runpy.run_path(str(root / "scripts/serve_dawn_web.py"))
    class QuietFiles(api["BrowserFiles"]):
        def log_message(self, fmt, *args):
            pass

    handler = partial(QuietFiles, directory=str(directory.resolve()))
    with api["BrowserServer"](("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}/"
            for engine in ENGINES:
                for kind, program in (("candidate", "public-candidate.mjs"), ("runtime", "full-boot-witness.mjs")):
                    record = evidence / f"{engine}.{kind}.json"
                    with (evidence / f"{engine}.{kind}.log").open("xb") as log:
                        result = subprocess.run(["node", programs / program, url, engine, record],
                                                stdout=log, stderr=subprocess.STDOUT, timeout=240)
                    if result.returncode:
                        raise ValueError(f"{engine} {kind} exited {result.returncode}")
        finally:
            server.shutdown()
            thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--expected-source-generation")
    parser.add_argument("--capture", action="store_true",
                        help="create a new evidence directory and run both browsers before verification")
    args = parser.parse_args()
    if args.capture:
        try:
            capture(args.directory, args.evidence)
        except (OSError, ValueError, subprocess.TimeoutExpired) as error:
            print(json.dumps({"schema": "kagiroi.browser_full_boot_verdict.v1", **DIAGNOSTIC,
                              "full_boot_verified": False, "reason": str(error)}, indent=2))
            return 1
    verdict = verify(args.directory, args.evidence, args.expected_source_generation)
    print(json.dumps(verdict, indent=2))
    return 0 if verdict["full_boot_verified"] else 1


if __name__ == "__main__":
    sys.exit(main())
