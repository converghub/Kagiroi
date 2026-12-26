#!/usr/bin/env python3
"""Materialize pinned commits and exact patches into a fresh private tree."""
from pathlib import Path
import hashlib, json, os, shutil, subprocess, tarfile

ROOT = Path(__file__).resolve().parents[4]
HERE = Path(__file__).resolve().parent
OUT = ROOT / "out/toolchains/qemu-virgl-metal-native-v19"
OLD = ROOT / "out/toolchains/qemu-virgl-metal-v1"
PROJECTS = {
    "virglrenderer": (OLD / "sources/virglrenderer", "d3c970599eb0bfbfe417b86d87fc0e0641da9512"),
    "qemu": (ROOT / "out/toolchains/qemu-virgl-metal-readback-v2/sources/qemu", "fdaf37123a5cf6d74a9da7cd97d1b5b18eadd305"),
}
def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for b in iter(lambda: f.read(1048576), b""): h.update(b)
    return h.hexdigest()
def main():
    if OUT.exists() or OUT.is_symlink(): raise SystemExit("native_v17_not_fresh")
    provenance = json.loads((HERE / "provenance.json").read_text())
    for patch in provenance["patches"]:
        if sha(HERE / "patches" / patch["path"]) != patch["sha256"]:
            raise SystemExit("native_patch_digest_mismatch")
    OUT.mkdir()
    extraction_caches = {}
    for name, (source, commit) in PROJECTS.items():
        got = subprocess.check_output(["git", "-C", str(source), "rev-parse", commit], text=True).strip()
        if got != commit: raise SystemExit("native_commit_mismatch")
        dest = OUT / "sources" / name
        dest.mkdir(parents=True)
        archive = OUT / (name + "-source.tar")
        with archive.open("xb") as f:
            subprocess.run(["git", "-C", str(source), "archive", "--format=tar", commit], stdout=f, check=True)
        with tarfile.open(archive) as tar:
            for m in tar.getmembers():
                if m.name.startswith("/") or ".." in Path(m.name).parts:
                    raise SystemExit("native_archive_path_invalid")
                if not (m.isdir() or m.isfile() or m.issym() or m.islnk()):
                    raise SystemExit("native_archive_entry_type_invalid")
                if m.issym() or m.islnk():
                    link = Path(m.linkname)
                    target = ((dest / m.name).parent / link).resolve() if m.issym() else (dest / link).resolve()
                    if link.is_absolute() or not target.is_relative_to(dest.resolve()):
                        raise SystemExit("native_archive_link_outside_source")
            tar.extractall(dest)
        # This is a newly generated extraction cache, never a retained source or
        # cold archive. Keep its digest; the extracted source/commit stay intact.
        extraction_caches[name] = {"sha256": sha(archive), "temporary_removed": True}
        archive.unlink()
        if name == "qemu":
            old_patch = ROOT / "xtask/support/toolchains/qemu-virgl-metal-readback-v5/patches/qemu-cocoa-scanout-readback.patch"
            if sha(old_patch) != "085809da6a672306d6eae901037e629c47ec5467a7bdef9669c0710f38bc5364":
                raise SystemExit("native_v5_baseline_patch_mismatch")
            subprocess.run(["git", "apply", "--check", str(old_patch)], cwd=dest, env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(dest.parent)), check=True)
            subprocess.run(["git", "apply", str(old_patch)], cwd=dest, env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(dest.parent)), check=True)
        files = [f for f in provenance["files"] if f["project"] == name]
        apply_env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(dest.parent))
        for f in files:
            p = dest / f["relative_path"]
            if f["new_file"]:
                if p.exists(): raise SystemExit("native_new_file_exists")
            elif sha(p) != f["preimage_sha256"]:
                raise SystemExit("native_preimage_mismatch:" + f["relative_path"])
        patch = next(p for p in provenance["patches"] if p["project"] == name)
        subprocess.run(["git", "apply", "--check", str(HERE / "patches" / patch["path"])], cwd=dest, env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(dest.parent)), check=True)
        subprocess.run(["git", "apply", str(HERE / "patches" / patch["path"])], cwd=dest, env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(dest.parent)), check=True)
        for f in files:
            if sha(dest / f["relative_path"]) != f["postimage_sha256"]:
                raise SystemExit("native_postimage_mismatch:" + f["relative_path"])
        (OUT / "build" / name).mkdir(parents=True)
    prefix = OUT / "prefix"
    # Exact unchanged dependencies only. The old renderer/QEMU are never
    # copied or updated; installation of the new renderer supplies its header.
    shutil.copytree(OLD / "prefix/include", prefix / "include")
    (prefix / "lib/pkgconfig").mkdir(parents=True)
    pinned_dependencies = {
        "libepoxy.0.dylib": "fd3138decc94b6e2572b5ae1db0e4aa36198650c42b7e14e5f3a6e9b18eba9c9",
        "libfdt.a": "3e01433b7dab62cdd89ddac63d92a96db550f102eb9d3d6304efb1276d42007a",
    }
    for n, want in pinned_dependencies.items():
        src = OLD / "prefix/lib" / n
        if sha(src) != want: raise SystemExit("native_dependency_digest_mismatch:" + n)
        shutil.copyfile(src, prefix / "lib" / n)
        if sha(prefix / "lib" / n) != want: raise SystemExit("native_dependency_copy_mismatch:" + n)
    (prefix / "lib/libepoxy.dylib").symlink_to("libepoxy.0.dylib")
    for n in ["epoxy.pc", "libfdt.pc"]:
        src = OLD / "prefix/lib/pkgconfig" / n
        if src.exists():
            (prefix / "lib/pkgconfig" / n).write_text(src.read_text().replace(str(OLD / "prefix"), str(prefix)))
    angle = prefix / "ANGLE.xcarchive/Products/usr/local/lib"
    angle.mkdir(parents=True)
    expected = {"libEGL.dylib":"b93c5bd448f2fda21b36420f3169c349d3e87c87ab2357ee5d461fc015b08241",
                "libGLESv2.dylib":"c59a2c7dfbd607e9b3f53627a24140a0df6bfa3d5f4f94e75c19888c9fd9b67b"}
    for n, want in expected.items():
        src = OLD / "prefix/ANGLE.xcarchive/Products/usr/local/lib" / n
        if sha(src) != want: raise SystemExit("native_angle_dependency_mismatch")
        shutil.copyfile(src, angle / n)
        if sha(angle / n) != want: raise SystemExit("native_angle_copy_mismatch")
    receipt = {"schema":"kagiroi.native_v17.prepared.v1", "source_commits":{n:c for n,(_,c) in PROJECTS.items()},
               "patches":provenance["patches"], "files":provenance["files"],
               "extraction_caches":extraction_caches,
               "dependency_sha256":dict(pinned_dependencies, **expected),
               "old_prefix_modified":False,"guest_started":False,"acceptance_eligible":False,"release_proof":False,"direct_merge":False}
    (OUT / "prepare-receipt.json").write_text(json.dumps(receipt, indent=2)+"\n")
    print(json.dumps({"prepared":str(OUT),"guest_started":False}))
if __name__ == "__main__": main()
