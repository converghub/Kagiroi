#!/usr/bin/env python3
"""Prepare the source manifest for this classifier using already pinned local inputs."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO / "scripts"))
import kagiroi_lean_module_diagnostic as checker


def pinned_files(checkout, revision):
    head = subprocess.check_output(["git", "-C", checkout, "rev-parse", "HEAD"], text=True).strip()
    if head != revision:
        raise ValueError("unexpected dependency revision: " + str(checkout))
    entries = subprocess.check_output(["git", "-C", checkout, "ls-tree", "-rz", revision])
    files = {}
    for entry in entries.split(b"\0"):
        if entry:
            metadata, relative = entry.split(b"\t", 1)
            mode, kind, oid = metadata.split()
            if kind == b"blob" and mode in (b"100644", b"100755"):
                files[checkout / relative.decode()] = oid.decode()
    return files


def pinned_bytes(path, files):
    data = path.read_bytes()
    oid = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
    if files.get(path) != oid:
        raise ValueError("source differs from pinned Git object: " + str(path))
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("translation", "aeneas", "packages", "exporter", "inventory", "output"):
        parser.add_argument("--" + name, required=True, type=Path)
    args = parser.parse_args()
    output = args.output.absolute()
    if not output.is_relative_to(REPO / "out/review"):
        parser.error("choose a fresh directory in this checkout's out/review")
    output.mkdir(mode=0o700)
    aeneas, exporter = args.aeneas.resolve(), args.exporter.resolve()
    files = pinned_files(aeneas, "daa85d7e89400fa978be83fedbc7e475a83f0889")
    files.update(pinned_files(exporter, "8554815c2dc6b7abe99ec1f08849c9759ba77947"))
    backend = aeneas / "backends/lean"
    packages = args.packages.resolve()
    roots = [backend]
    for dependency in json.loads(pinned_bytes(backend / "lake-manifest.json", files))["packages"]:
        path = packages / dependency["name"]
        files.update(pinned_files(path, dependency["rev"]))
        roots.append(path)
    inventory = args.inventory.read_bytes()
    builtin = {".".join(Path(f["path"]).relative_to("lib/lean").with_suffix("").parts)
               for f in json.loads(inventory)["files"]
               if f["path"].startswith("lib/lean/") and f["path"].endswith(".olean")}
    fixed = {"Core": args.translation.resolve() / "generate/Core.lean",
             "Export": args.exporter.resolve() / "Export.lean"}
    for name in ("BackendResult", "Projection", "XtaskCoverage", "CoverageAudit"):
        source = output / (name + ".lean")
        checker.base.create_file(source, Path(__file__).with_name(source.name).read_bytes())
        fixed[name] = source
    modules = {}

    def visit(name):
        if name in builtin or name in modules:
            return
        paths = [fixed[name]] if name in fixed else [r / checker.module_path(name) for r in roots
                                                    if (r / checker.module_path(name)).is_file()]
        if len(paths) != 1:
            parser.error("expected one source for " + name)
        data = (paths[0].read_bytes() if name in fixed and name != "Export"
                else pinned_bytes(paths[0], files))
        header = checker.source_header(data)
        modules[name] = dict(name=name, source=str(paths[0]), bytes=len(data),
                             sha256=hashlib.sha256(data).hexdigest(), **header)
        for dep in header["imports"]:
            visit(dep)

    visit("Core")
    visit("CoverageAudit")
    assets = []
    for component, script in [("MakeEditLink", "makeEditLink"), ("Basic", "interactiveExpr"),
                              ("OfRpcMethod", "ofRpcMethod"), ("FilterDetails", "filterDetails")]:
        name = "ProofWidgets.Component." + component
        relative = "widget/js/" + script + ".js"
        source = packages / "proofwidgets" / relative
        data = pinned_bytes(source, files)
        assets.append(dict(source=str(source), destination=relative, bytes=len(data),
                           sha256=hashlib.sha256(data).hexdigest(), consumers=[name]))
    manifest = dict(schema=checker.SCHEMA, entry_modules=["CoverageAudit"], static_data=assets,
                    modules=[modules[n] for n in sorted(modules)],
                    toolchain_inventory_sha256=hashlib.sha256(inventory).hexdigest())
    raw = (json.dumps(manifest, sort_keys=True, indent=2) + "\n").encode()
    checker.base.create_file(output / "manifest.json", raw)
    print(hashlib.sha256(raw).hexdigest())


if __name__ == "__main__":
    main()
