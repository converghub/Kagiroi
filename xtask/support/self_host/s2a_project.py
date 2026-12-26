"""Materialize the editable app, keeping all library sources on the read-only image."""
from pathlib import Path
import shutil
import json
import os


def prepare(source, dest, service=False, *, guest_source=None):
    source, dest = Path(source), Path(dest)
    app = Path("libraryOS/diagnosticsos" if service else "apps/hello_world")
    mounted_source = Path(guest_source) if guest_source is not None else source
    original = source / app
    for name in json.loads((source / "app-files.json").read_bytes()):
        path = Path(name)
        if path.is_absolute() or ".." in path.parts:
            raise ValueError("invalid application source path")
        target = dest / app / path
        target.parent.mkdir(parents=True, exist_ok=True)
        with (original / path).open("rb") as before, target.open("xb") as after:
            shutil.copyfileobj(before, after)
    probe = (mounted_source.parent / ("s2b-version-check" if service else "s2a-version-check")).as_posix()
    patch = '\n[patch.crates-io]\nversion_check = { path = ' + json.dumps(probe) + ' }\n'
    (dest / "Cargo.toml").write_bytes((source / "app-workspace.toml").read_bytes() + patch.encode())
    (dest / "Cargo.lock").write_bytes((source / "Cargo.lock").read_bytes())
    manifest = dest / app / "Cargo.toml"
    data = manifest.read_bytes()
    dependencies = (("../common", "../../abi", "../kagiroi_compat_rt", "../kagiroi_rt",
                     "../../crates/remoteops_auth_protocol") if service else ("../../libraryOS/linux_compat",))
    for dependency in dependencies:
        before = f'path = "{dependency}"'.encode()
        # DiagnosticsOS declares its compat runtime for both native and other targets.
        count = 2 if service and dependency == "../kagiroi_compat_rt" else 1
        if data.count(before) != count:
            raise ValueError(f"{app} dependency declaration changed: {dependency}")
        absolute = Path(os.path.normpath(mounted_source / app / dependency))
        if not absolute.is_relative_to(mounted_source):
            raise ValueError("dependency outside the read-only source tree")
        data = data.replace(before, ("path = " + json.dumps(str(absolute))).encode())
    manifest.write_bytes(data)
