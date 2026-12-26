#!/usr/bin/python3.11
"""Compile a snapshot of the live guest app in the nominated Cargo workspace."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

EDITABLE = Path("/workspace/kagiroi")
ROOT = Path("/tmp/dawn-hello-build")
INVENTORY = Path("/opt/kagiroi/s2a-source/app-files.json")
PACKAGE = Path("apps/hello_world")
TARGET = "aarch64-unknown-none"


def read_input(root, relative):
    # Hold each directory while opening its child. A changing symlink must
    # never point the snapshotter at a different user's file.
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    directory = os.open(root, flags)
    try:
        for component in relative.parts[:-1]:
            child = os.open(component, flags, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(relative.name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=directory)
        with os.fdopen(fd, "rb") as source:
            return source.read()
    finally:
        os.close(directory)


def input_paths(inventory):
    names = [Path("Cargo.lock"), Path("Cargo.toml"), Path(".cargo/config.toml")]
    for name in json.loads(inventory.read_bytes()):
        path = Path(name)
        if path.is_absolute() or ".." in path.parts or not path.parts:
            raise ValueError("unexpected app input")
        names.append(PACKAGE / path)
    return sorted(names)


def snapshot(editable, build, inventory):
    digest = hashlib.sha256()
    for path in input_paths(inventory):
        data = read_input(editable, path)
        dest = build / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open("xb") as out:
            out.write(data)
        digest.update(path.as_posix().encode() + b"\0" + hashlib.sha256(data).digest())
    return digest.hexdigest()


def candidate_source(original, greeting):
    # Rust byte strings admit literal printable ASCII except quotes and escapes.
    base = b"Hello from Kagiroi User Space!"
    if (not 0 < len(greeting) <= 256
            or not greeting.isascii() or not greeting.isprintable() or greeting.startswith("-")
            or '"' in greeting or "\\" in greeting or greeting.encode() == base):
        raise ValueError("expected one changed literal ASCII greeting")
    literal = b'const GREETING: &[u8] = b"' + base + b'\\n";'
    if original.count(base) != 1 or original.count(literal) != 1:
        raise ValueError("unexpected base greeting")
    return original.replace(base, greeting.encode())


def prepare_seed(build, inventory):
    # Reconstruct the installed manifests and linker config using the same
    # boot-image inputs as install_dawn_codex_workspace. No editable file
    # supplies bytes to Cargo, even if the workspace changes during the check.
    import runpy
    prefix = inventory.parent.parent
    prepare = runpy.run_path(str(prefix / "s2a_project.py"))["prepare"]
    prepare(inventory.parent, build)
    config = runpy.run_path(str(prefix / "self-host-s1b.py"))["CONFIG"]
    (build / ".cargo").mkdir()
    (build / ".cargo/config.toml").write_bytes(config.replace(b"s1b-vendor", b"s2a-vendor"))


def single_snapshot(build, inventory, mode, greeting, shared_digest):
    if mode not in ("--check-edit", "--try-greeting"):
        raise ValueError("expected a single candidate")
    main = PACKAGE / "src/main.rs"
    prepare_seed(build, inventory)
    paths = input_paths(inventory)
    if paths.count(main) != 1:
        raise ValueError("expected one main.rs")
    original = read_input(build, main)
    changed = candidate_source(original, greeting)
    digest = hashlib.sha256()
    expected = hashlib.sha256()
    for path in paths:
        data = changed if path == main else read_input(build, path)
        before = original if path == main and mode == "--try-greeting" else data
        key = path.as_posix().encode() + b"\0"
        expected.update(key + hashlib.sha256(before).digest())
        digest.update(key + hashlib.sha256(data).digest())
    if expected.hexdigest() != shared_digest:
        raise ValueError("unexpected workspace inputs before attachment")
    (build / main).write_bytes(changed)
    if read_input(build, main) != changed:
        raise ValueError("candidate write failed")
    print(json.dumps({"mode": mode, "path": str(main), "workspace_written": False,
                      "workspace_inputs_sha256": shared_digest,
                      "original_sha256": hashlib.sha256(original).hexdigest(),
                      "candidate_sha256": hashlib.sha256(changed).hexdigest(),
                      "build_inputs_sha256": digest.hexdigest()}), flush=True)
    return digest.hexdigest()


def build_environment():
    paths = {key: ROOT / name for key, name in
             (("HOME", "home"), ("CARGO_HOME", "cargo"), ("TMPDIR", "tmp"), ("CARGO_TARGET_DIR", "target"))}
    for path in paths.values():
        path.mkdir(mode=0o700)
    seed = "/opt/kagiroi/rust"
    host = seed + "/lib/rustlib/aarch64-unknown-linux-gnu"
    env = {key: str(value) for key, value in paths.items()}
    env.update({"PATH": seed + "/bin:" + host + "/bin:/usr/bin:/bin",
                "LD_LIBRARY_PATH": seed + "/lib:" + host + "/lib", "RUSTC": "rustc",
                "CARGO_NET_OFFLINE": "true", "LC_ALL": "C"})
    return env


def cargo_command(live_digest=None, *, tune=None):
    if tune not in (None, "opt2", "batch"):
        raise ValueError("unknown live trial")
    if tune and not live_digest:
        raise ValueError("optimization trial requires a live build")
    features = "dawn-live" if live_digest else "linux-child-stdio"
    if tune == "batch":
        features = "dawn-live-batch"
    command = ["/opt/kagiroi/rust/bin/cargo", "-Zhost-config", "-Ztarget-applies-to-host",
               "rustc" if live_digest else "build", "--offline", "--locked", "-j", "1",
               "--target", TARGET, "--package", "hello_world", "--bin", "hello_world",
               "--features", features,
               "--message-format=json"]
    if live_digest:
        # Invalidate just the app even with coarse mtimes and same-size edits.
        command.extend(["--", "-Cmetadata=" + live_digest])
        if tune == "opt2":
            # Only the final binary changes. Keep the locked dependencies,
            # target and debug assertions of the baseline.
            command.append("-Copt-level=2")
    return command


def main():
    # Each nominated build has a fresh private /tmp. An existing snapshot
    # means this invocation cannot claim these inputs as its own.
    ROOT.mkdir(mode=0o700)
    if len(sys.argv) == 1:
        source_hash = snapshot(EDITABLE, ROOT, INVENTORY)
    elif len(sys.argv) == 4:
        source_hash = single_snapshot(ROOT, INVENTORY, *sys.argv[1:])
    else:
        raise ValueError("expected a single candidate")
    env = build_environment()
    print("Building hello_world from guest source " + source_hash, flush=True)
    # Cargo and rustc use normal seekable files as they do in S2a. Only the
    # coordinator writes to the terminal's strict generation-bound sink.
    with (ROOT / "artifacts.jsonl").open("xb+") as events, (ROOT / "build.log").open("xb+") as log:
        status = subprocess.call(cargo_command(), cwd=ROOT, env=env, stdout=events, stderr=log)
        log.seek(0)
        for line in log:
            if len(line) > 600 and b"rustc " in line:
                line = b"rustc: " + line[-160:]
            sys.stdout.buffer.write(line)
        events.seek(0)
        for line in events:
            event = json.loads(line)
            if event.get("reason") == "compiler-message" and event["message"]["level"] == "error":
                print(event["message"]["rendered"] or event["message"]["message"], flush=True)
        sys.stdout.flush()
    return status


if __name__ == "__main__":
    sys.exit(main())
