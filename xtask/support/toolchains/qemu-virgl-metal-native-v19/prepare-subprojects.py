#!/usr/bin/env python3
"""Complete the exact QEMU archive with its pinned local wrap projects."""
from pathlib import Path
import configparser
import hashlib
import json
import shutil
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parents[4]
OUT = ROOT / "out/toolchains/qemu-virgl-metal-native-v19"
SOURCE = OUT / "sources/qemu"
OLD = ROOT / "out/toolchains/qemu-virgl-metal-readback-v2/sources/qemu/subprojects"
COMMITS = {
    "keycodemapdb": "f5772a62ec52591ff6870b7e8ef32482371f22c6",
    "berkeley-softfloat-3": "b64af41c3276f97f0e181920400ee056b9c88037",
    "berkeley-testfloat-3": "e7af9751d9f9fd3b47911f51a5cfd08af256a9ab",
}

def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()

def main():
    receipt_path = OUT / "subprojects-receipt.json"
    if receipt_path.exists() or SOURCE.is_symlink():
        raise SystemExit("native_subprojects_not_fresh")
    records = []
    for name, commit in COMMITS.items():
        wrap = SOURCE / "subprojects" / (name + ".wrap")
        config = configparser.ConfigParser()
        config.read(wrap)
        if config["wrap-git"]["revision"] != commit:
            raise SystemExit("native_subproject_revision_mismatch")
        dest = SOURCE / "subprojects" / name
        if dest.exists():
            raise SystemExit("native_subproject_destination_exists")
        archive = OUT / (name + "-source.tar")
        with archive.open("xb") as f:
            subprocess.run(["git", "-C", str(OLD / name), "archive", "--format=tar", commit], stdout=f, check=True)
        dest.mkdir()
        with tarfile.open(archive) as tar:
            for m in tar.getmembers():
                if m.name.startswith("/") or ".." in Path(m.name).parts or not (m.isdir() or m.isfile()):
                    raise SystemExit("native_subproject_archive_entry_invalid")
            tar.extractall(dest)
        overlay = config["wrap-git"].get("patch_directory")
        if overlay:
            if overlay != name:
                raise SystemExit("native_subproject_overlay_invalid")
            overlay_root = SOURCE / "subprojects/packagefiles" / overlay
            for p in sorted(overlay_root.rglob("*")):
                if p.is_symlink():
                    raise SystemExit("native_subproject_overlay_symlink")
                if p.is_file():
                    target = dest / p.relative_to(overlay_root)
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(p, target)
        records.append({"name": name, "commit": commit, "wrap_sha256": sha(wrap),
                        "archive_sha256": sha(archive), "overlay": overlay,
                        "files": {str(p.relative_to(dest)): sha(p) for p in sorted(dest.rglob("*")) if p.is_file()}})
    receipt = {"schema": "kagiroi.native_qemu_subprojects.v1", "projects": records,
               "guest_started": False, "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
    with receipt_path.open("x") as f:
        json.dump(receipt, f, indent=2)
        f.write("\n")
    print(json.dumps({"prepared": list(COMMITS), "receipt": str(receipt_path)}))

if __name__ == "__main__":
    main()
