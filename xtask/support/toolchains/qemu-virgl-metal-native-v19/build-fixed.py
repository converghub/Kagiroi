#!/usr/bin/env python3
"""Fixed stages for the isolated native-observer provider; no guest execution."""
from pathlib import Path
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[4]
HERE = Path(__file__).resolve().parent
OUT = ROOT / "out/toolchains/qemu-virgl-metal-native-v19"
OLD = ROOT / "out/toolchains/qemu-virgl-metal-v1"
PREFIX = OUT / "prefix"
ANGLE_INCLUDE = OLD / "sources/WebKit/Source/ThirdParty/ANGLE/include"
ANGLE_LIB = PREFIX / "ANGLE.xcarchive/Products/usr/local/lib"
DEPENDENCIES = {
    "lib/libepoxy.0.dylib": "fd3138decc94b6e2572b5ae1db0e4aa36198650c42b7e14e5f3a6e9b18eba9c9",
    "lib/libfdt.a": "3e01433b7dab62cdd89ddac63d92a96db550f102eb9d3d6304efb1276d42007a",
    "ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib": "b93c5bd448f2fda21b36420f3169c349d3e87c87ab2357ee5d461fc015b08241",
    "ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib": "c59a2c7dfbd607e9b3f53627a24140a0df6bfa3d5f4f94e75c19888c9fd9b67b",
}
STAGES = ("renderer-configure", "renderer-build", "renderer-install",
          "qemu-configure", "qemu-build", "qemu-install")

# The corrections in the order of their patches (0003 to 0018).
CORRECTIONS = ("corrections", "feature-corrections", "cocoa-corrections", "ledger-corrections",
               "initial-corrections", "retire-corrections", "display-corrections",
               "display-type-corrections", "present-corrections", "scanout-corrections",
               "observer-corrections", "content-corrections", "metal-corrections",
               "startup-corrections", "visible-startup-corrections",
               "front-regardless-corrections")

def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for b in iter(lambda: f.read(1048576), b""):
            h.update(b)
    return h.hexdigest()

def correction_series():
    return [json.loads((HERE / (name + ".json")).read_text()) for name in CORRECTIONS]

def before_correction(name, relative_path, destination):
    """Write a QEMU source file as it was before the correction `name`.

    The corpora compile it to show that they still tell the old mistake from
    the fix. The patches of this folder are taken back from the built source,
    and every step must give the digest that the correction recorded.
    """
    destination.mkdir(parents=True)
    path = destination / relative_path
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(OUT / "sources/qemu" / relative_path, path)
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(destination.parent))
    for step in reversed(CORRECTIONS[CORRECTIONS.index(name):]):
        correction = json.loads((HERE / (step + ".json")).read_text())
        row = next((f for f in correction["files"] if f["relative_path"] == relative_path), None)
        if row is None:
            continue
        if sha(path) != row["postimage_sha256"]:
            raise SystemExit("native_prior_postimage_mismatch:" + relative_path)
        for patch in reversed(correction["patches"]):
            subprocess.run(["git", "apply", "-R", "--include=" + relative_path,
                            str(HERE / "patches" / patch["path"])], cwd=destination, env=env, check=True)
        if row["preimage_sha256"] is None or sha(path) != row["preimage_sha256"]:
            raise SystemExit("native_prior_preimage_mismatch:" + relative_path)
    return path

def validate():
    for p in (OUT, PREFIX, OUT / "sources", OUT / "build"):
        if p.is_symlink() or not p.is_dir():
            raise SystemExit("native_provider_directory_invalid")
    prepared = json.loads((OUT / "prepare-receipt.json").read_text())
    provenance = json.loads((HERE / "provenance.json").read_text())
    series = correction_series()
    corrected = {(f["project"], f["relative_path"]): f for c in series for f in c["files"]}
    if prepared["files"] != provenance["files"] or prepared["patches"] != provenance["patches"]:
        raise SystemExit("native_prepare_binding_mismatch")
    for f in provenance["files"]:
        p = OUT / "sources" / f["project"] / f["relative_path"]
        want = corrected.get((f["project"], f["relative_path"]), f)["postimage_sha256"]
        if p.is_symlink() or sha(p) != want:
            raise SystemExit("native_postimage_changed:" + f["relative_path"])
    for f in corrected.values():
        if sha(OUT / "sources" / f["project"] / f["relative_path"]) != f["postimage_sha256"]:
            raise SystemExit("native_correction_changed:" + f["relative_path"])
    for p in (p for c in series for p in c["patches"]):
        if sha(HERE / "patches" / p["path"]) != p["sha256"]:
            raise SystemExit("native_correction_patch_changed")
    for name, want in DEPENDENCIES.items():
        if sha(PREFIX / name) != want:
            raise SystemExit("native_dependency_changed:" + name)
    return prepared

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("stage", choices=STAGES, nargs="?")
    parser.add_argument("--validate-only", action="store_true")
    arguments = parser.parse_args()
    if arguments.validate_only:
        if arguments.stage is not None:
            parser.error("validate-only does not accept a build stage")
        validate()
        print(json.dumps({"schema": "kagiroi.native_provider_source_validation.v1",
                          "source_validated": True, "guest_started": False,
                          "acceptance_eligible": False, "release_proof": False, "direct_merge": False}))
        return
    if arguments.stage is None:
        parser.error("build stage required")
    stage = arguments.stage
    prepared = validate()
    project = "virglrenderer" if stage.startswith("renderer-") else "qemu"
    source, build = OUT / "sources" / project, OUT / "build" / project
    if source.is_symlink() or build.is_symlink() or not build.is_dir():
        raise SystemExit("native_build_directory_invalid")
    if project == "qemu":
        subprojects = json.loads((OUT / "subprojects-receipt.json").read_text())
        expected = {"keycodemapdb": "f5772a62ec52591ff6870b7e8ef32482371f22c6",
                    "berkeley-softfloat-3": "b64af41c3276f97f0e181920400ee056b9c88037",
                    "berkeley-testfloat-3": "e7af9751d9f9fd3b47911f51a5cfd08af256a9ab"}
        if {p["name"]: p["commit"] for p in subprojects["projects"]} != expected:
            raise SystemExit("native_subprojects_binding_mismatch")
        for p in subprojects["projects"]:
            directory = source / "subprojects" / p["name"]
            actual = {str(f.relative_to(directory)): sha(f) for f in sorted(directory.rglob("*")) if f.is_file()}
            if actual != p["files"]:
                raise SystemExit("native_subproject_changed:" + p["name"])
    env = dict(os.environ)
    for key in ("CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "PKG_CONFIG_LIBDIR"):
        env.pop(key, None)
    env["PKG_CONFIG_PATH"] = str(PREFIX / "lib/pkgconfig")
    env["PATH"] = str(OLD / "python-venv/bin") + os.pathsep + env.get("PATH", "/usr/bin:/bin")
    env["GIT_CEILING_DIRECTORIES"] = str(source.parent)
    if stage.endswith("configure") and any(build.iterdir()):
        raise SystemExit("native_configure_build_not_fresh")
    if stage == "renderer-configure":
        argv = ["/opt/homebrew/bin/meson", "setup", str(build), str(source),
                "--prefix=" + str(PREFIX), "--buildtype=release", "--wrap-mode=nodownload",
                "-Dplatforms=egl", "-Dvenus=false", "-Dneptune=false", "-Dvtest=false",
                "-Dcheck-gl-errors=true", "-Dc_args=-I" + str(ANGLE_INCLUDE),
                "-Dc_link_args=-L" + str(ANGLE_LIB)]
    elif stage == "qemu-configure":
        if not (PREFIX / "include/virgl/virgl_native_observation.h").is_file():
            raise SystemExit("native_renderer_header_not_installed")
        argv = [str(source / "configure"), "--prefix=" + str(PREFIX),
                "--target-list=aarch64-softmmu", "--enable-opengl", "--enable-virglrenderer",
                "--enable-cocoa", "--enable-hvf", "--disable-pvg", "--disable-gtk", "--disable-docs",
                "--disable-download", "--enable-fdt",
                "--extra-cflags=-I" + str(ANGLE_INCLUDE) + " -I" + str(PREFIX / "include"),
                "--extra-ldflags=-L" + str(ANGLE_LIB) + " -L" + str(PREFIX / "lib"),
                "--python=" + str(OLD / "python-venv/bin/python3")]
    elif stage.endswith("build"):
        argv = ["/opt/homebrew/bin/ninja", "-C", str(build), "-j8"]
    else:
        argv = ["/opt/homebrew/bin/ninja", "-C", str(build), "install"]
    receipts = OUT / "build-receipts"
    receipts.mkdir(exist_ok=True)
    receipt_path = receipts / (stage + "-" + str(time.time_ns()) + ".json")
    header_inventory = {str(base): {str(p.relative_to(base)): sha(p) for p in sorted(base.rglob("*")) if p.is_file()}
                        for base in (ANGLE_INCLUDE, PREFIX / "include")}
    record = {"schema": "kagiroi.native_provider_build_stage.v1", "stage": stage,
              "argv": argv, "cwd": str(build), "pkg_config_path": env["PKG_CONFIG_PATH"],
              "source_commits": prepared["source_commits"], "patches": prepared["patches"],
              "correction_series": correction_series(), "actual_header_input_sha256": header_inventory,
              "dependency_sha256": DEPENDENCIES, "guest_started": False,
              "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
              "executable_sha256": sha(Path(argv[0]).resolve()), "status": "started"}
    with receipt_path.open("x") as f:
        json.dump(record, f, indent=2)
        f.write("\n")
    print(json.dumps({"stage": stage, "receipt": str(receipt_path)}), flush=True)
    result = subprocess.run(argv, cwd=build, env=env)
    validate()
    record.update(status="complete", exit_code=result.returncode)
    receipt_path.write_text(json.dumps(record, indent=2) + "\n")
    raise SystemExit(result.returncode)

if __name__ == "__main__":
    main()
