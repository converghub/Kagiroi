#!/usr/bin/env python3
"""Bind only the fresh installed provider's core imports to its own prefix."""
from pathlib import Path
import argparse
import hashlib
import json
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
OUT = ROOT / "out/toolchains/qemu-virgl-metal-native-v19"
PREFIX = OUT / "prefix"
OLD = ROOT / "out/toolchains/qemu-virgl-metal-v1/prefix"

def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def imports(p):
    lines = subprocess.check_output(["/usr/bin/otool", "-L", str(p)], text=True).splitlines()[1:]
    return [line.strip().split(" (compatibility")[0] for line in lines]

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("project", choices=("renderer", "qemu"))
    project = parser.parse_args().project
    target = PREFIX / ("lib/libvirglrenderer.1.dylib" if project == "renderer" else "bin/qemu-system-aarch64")
    if target.is_symlink() or not target.is_file():
        raise SystemExit("native_installed_target_invalid")
    replacements = {
        str(OLD / "lib/libepoxy.0.dylib"): str(PREFIX / "lib/libepoxy.0.dylib"),
        "@loader_path/../../../libEGL.dylib": str(PREFIX / "ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib"),
        "@loader_path/../../../libGLESv2.dylib": str(PREFIX / "ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib"),
    }
    before, before_sha = imports(target), sha(target)
    changes = []
    for old, new in replacements.items():
        if old in before:
            subprocess.run(["/usr/bin/install_name_tool", "-change", old, new, str(target)], check=True)
            changes.append({"old": old, "new": new})
    after = imports(target)
    if any(str(OLD) in name or name.startswith("@loader_path/../../../lib") for name in after):
        raise SystemExit("native_old_prefix_or_unbound_angle_import")
    # Only fresh copies are signed. QEMU keeps its canonical HVF entitlement.
    argv = ["/usr/bin/codesign", "--force", "--sign", "-"]
    if project == "qemu":
        argv += ["--entitlements", str(OUT / "sources/qemu/accel/hvf/entitlements.plist")]
    subprocess.run(argv + [str(target)], check=True)
    subprocess.run(["/usr/bin/codesign", "--verify", str(target)], check=True)
    receipt = {"schema": "kagiroi.native_provider_link_binding.v1", "project": project,
               "target": str(target), "before_sha256": before_sha, "sha256": sha(target),
               "before_imports": before, "imports": after, "changes": changes,
               "old_prefix_modified": False, "guest_started": False,
               "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
    path = OUT / (project + "-link-receipt.json")
    with path.open("x") as f:
        json.dump(receipt, f, indent=2)
        f.write("\n")
    print(json.dumps({"receipt": str(path), "sha256": receipt["sha256"]}))

if __name__ == "__main__":
    main()
