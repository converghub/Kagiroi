"""Exercise fail-closed decisions against two actual measured browser runs."""
import argparse
import base64
import copy
import gzip
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import tempfile

ROOT = Path(__file__).resolve().parents[3]
verify = runpy.run_path(str(ROOT / "scripts/kagiroi_browser_full_boot.py"))["verify"]


def exercise(directory, evidence):
    original = verify(directory, evidence)
    if not original["full_boot_verified"]:
        raise ValueError("supply a passing pair of original browser observations")
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        copies = Path(tmp) / "observations"
        copies.mkdir()
        for p in evidence.glob("*.json"):
            if p.name.endswith((".runtime.json", ".candidate.json")):
                shutil.copyfile(p, copies / p.name)

        def denied(case, source=None, bundle=directory):
            observation = verify(bundle, copies, source)
            if observation["full_boot_verified"] or "reason" not in observation:
                raise AssertionError(case)
            failures.append({"case": case, "reason": observation["reason"]})

        denied("wrong requested source", "sha256:" + "0" * 64)
        for engine in ("chromium", "webkit"):
            for kind in ("candidate", "runtime"):
                target = copies / f"{engine}.{kind}.json"
                raw = target.read_bytes()
                target.unlink()
                denied(f"{engine} missing {kind}")
                original_row = json.loads(raw)
                for mode in ("normal", "recovery"):
                    if kind == "candidate":
                        cases = ["wrong generation", "wrong received bytes", "wrong orchestrator", "reversed kernel handover", "changed compiled module", "replayed first app"]
                    else:
                        cases = ["wrong source", "missing service", "missing first window", "failed stage", "first app failed"]
                    for case in cases:
                        row = copy.deepcopy(original_row)
                        if kind == "candidate":
                            part = row[mode]
                            if case == "wrong generation":
                                part["boot_record"]["page"]["generation"] = "0" * 64
                            if case == "wrong received bytes":
                                part["fetched"][0]["sha256"] = "0" * 64
                            if case == "changed compiled module":
                                part["wasm_digests"][0]["sha256"] = "0" * 64
                            if case == "wrong orchestrator":
                                part["wasm_instantiated_in_page"] = ["kernel.wasm"]
                            if case == "reversed kernel handover":
                                instances = part["wasm_instantiated_in_page"]
                                instances.remove("kernel.wasm")
                                instances.append("kernel.wasm")
                            if case == "replayed first app":
                                part["boot_record"]["steps"][-1]["unit"] = part["boot_record"]["steps"][1]["unit"]
                        else:
                            part = row["modes"][mode]
                            steps = part["after"]["steps"]
                            if case == "wrong source":
                                part["binding"]["source_generation"] = "sha256:" + "0" * 64
                            if case == "missing service":
                                steps[:] = [s for s in steps if s.get("service") != "diagnostics"]
                            if case == "missing first window":
                                steps[:] = [s for s in steps if s.get("name") != "wayland_window_mapped"]
                            if case == "failed stage":
                                part["before"]["failed_stage"] = "display.core"
                            if case == "first app failed":
                                steps[-1]["outcome"] = 1
                        target.write_text(json.dumps(row))
                        denied(f"{engine} {mode} {case}")
                target.write_bytes(raw)
        broken = Path(tmp) / "bundle"
        shutil.copytree(directory, broken)
        module = broken / original["generation"] / "kernel.wasm"
        with module.open("ab") as stream:
            stream.write(b"!")
        denied("changed packaged kernel", bundle=broken)
        for name, reason in (("kernel.wasm", "served module differs from build object"),
                             ("display.wasm", "served module differs from build object"),
                             ("system/displayos.wasm", "ambiguous boot image"),
                             ("system/hello_world.wasm", "build object differs for hello_world")):
            rebound = Path(tmp) / name.replace("/", "_")
            shutil.copytree(directory, rebound)
            old = original["generation"]
            selected = rebound / old
            target = selected / name
            if name == "system/displayos.wasm":
                shutil.copyfile(selected / "display.wasm", target)
            else:
                with target.open("ab") as stream:
                    stream.write(b"!")
            inventory = selected / "assets.json"
            rows = json.loads(inventory.read_bytes())
            rows[name] = hashlib.sha256(target.read_bytes()).hexdigest()
            inventory.write_text(json.dumps(rows))
            new = hashlib.sha256(inventory.read_bytes()).hexdigest()
            selected.rename(rebound / new)
            entry = rebound / "index.html"
            entry.write_bytes(entry.read_bytes().replace(old.encode(), new.encode()))
            denied("rehashed but wrong build object " + name, bundle=rebound)
            if reason not in failures[-1]["reason"]:
                raise AssertionError(failures[-1])
        original_modules = json.loads((directory / original["generation"] / "modules.json").read_bytes())
        transforms = [("display.wasm", name) for name in ("descriptor", "different bytes", "truncated")]
        if "gzip" in original_modules["programs"]["hello_world"]:
            transforms.append(("system/hello_world.wasm", "different bytes"))
        for ordinal, (module_name, change) in enumerate(transforms):
            rebound = Path(tmp) / f"gzip-{ordinal}"
            shutil.copytree(directory, rebound)
            old = original["generation"]
            selected = rebound / old
            manifest = selected / "modules.json"
            modules = json.loads(manifest.read_bytes())
            descriptor = modules["display"] if module_name == "display.wasm" else modules["programs"]["hello_world"]
            packed_name = module_name + ".pack"
            packed = selected / packed_name
            if change == "descriptor":
                descriptor["gzip"]["size"] += 1
                reason = "gzip description differs"
            else:
                data = gzip.compress(b"different build contents", mtime=0) if change == "different bytes" else packed.read_bytes()[:-8]
                packed.write_bytes(data)
                descriptor["gzip"] = {"integrity": "sha256-" + base64.b64encode(hashlib.sha256(data).digest()).decode(),
                                      "size": len(data)}
                reason = "gzip does not expand" if change == "different bytes" else "invalid gzip file"
            manifest.write_text(json.dumps(modules))
            inventory = selected / "assets.json"
            rows = json.loads(inventory.read_bytes())
            for name in (packed_name, "modules.json"):
                rows[name] = hashlib.sha256((selected / name).read_bytes()).hexdigest()
            inventory.write_text(json.dumps(rows))
            new = hashlib.sha256(inventory.read_bytes()).hexdigest()
            selected.rename(rebound / new)
            entry = rebound / "index.html"
            entry.write_bytes(entry.read_bytes().replace(old.encode(), new.encode()))
            denied("rehashed gzip " + module_name + " " + change, bundle=rebound)
            if reason not in failures[-1]["reason"]:
                raise AssertionError(failures[-1])
    return failures


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    rows = exercise(args.directory, args.evidence)
    print(json.dumps({"rejected": len(rows), "cases": rows}, indent=2))
