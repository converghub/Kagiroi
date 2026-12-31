"""Prepare and rebind executable, tool, input and code identities."""

from pathlib import Path
import secrets
import shutil
import subprocess

import bundle
from elf import dynamic, soname
from probe import digest, encode
from evolution import admission, experiment, policy, resources, rootfs
from evolution.fixtures import Catalog, LEGACY, HERE, public, trial_locks
from evolution.image import check, equal, file_sha, read_json, write_json, witness

BASIC = ("resolve.py", "journal.py", "elf.py", "probe.py")
MODULES = ("observations.py", "policy.py", "experiment.py", "wire.py", "admission.py", "single.py",
           "resources.py", "demand.py")
LEARNING = ("transcript.py", "probes.py", "Rule.lean.in", "lean_files.json")
LOCKS = ("sixth.json", "sixth_order.json",
         "fifth.json", "fifth_order.json", "fourth.json", "fourth_order.json", "fresh.json",
         "extra_order.json", "corpus.json", "selection.json", "calibration.json", "observed.json",
         "supplement.json")
COMMAND = "run --emit trial01 python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py"


def scripts(learn):
    paths = {"guest.py": HERE / "runner.py"}
    paths.update({name: bundle.HERE / name for name in BASIC})
    paths.update({"evolution/" + name: HERE / name for name in MODULES + (LEARNING if learn else ())})
    return paths


def implementation():
    # Include controls, evaluators and the two disk drivers as well as
    # the exact policy-generating code. Do not send these files to apps.
    items = {name: file_sha(src) for name, src in scripts(True).items()}
    for name in ("fixtures.py", "pack.py", "image.py", "session.py", "replay.py", "formal.py",
                 "compatibility.py", "elf_layout.py", "rootfs.py", "packages.py",
                 "comparison.py", "comparison_linux.py", "adapt.py", "shelf.py", "Demand.lean",
                 "demand_proof.py", "closure_proof.py", "DependencyClosure.lean",
                 "semantics.py", "factors.py", "cold.py", "linux.py", "reference_guest.py", "external.py", "debian.py",
                 "timed.py", "timed_guest.py", "timed_linux.py", "clock_tasks.json",
                 "Generality.lean", "OpenDescriptions.lean", "TimerArithmetic.lean", "negative.json", *LOCKS):
        items["evolution/" + name] = file_sha(HERE / name)
    for name in ("bundle.py", "evolve.py", "reference.py"):
        items[name] = file_sha(bundle.HERE / name)
    for name in ("kagiroi_dawn_record.py", "kagiroi_lean_diagnostic.py", "build_compat_rootfs.py",
                 "kagiroi_parallel_workspace.py"):
        items["scripts/" + name] = file_sha(bundle.ROOT / "scripts" / name)
    return experiment.identity(items)


def copy_scripts(folder, learn):
    (folder / "evolution").mkdir()
    for name, source in scripts(learn).items():
        shutil.copyfile(source, folder / name)
    (folder / "guest.py").chmod(0o755)


def stage_tools(source, target):
    pin = admission.inventory()
    target.mkdir()
    if source.is_dir():
        for name, sha in pin["files"].items():
            path = source / name
            check(file_sha(path) == sha, "wrong Lean tool")
            dest = target / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, dest)
    else:
        # Only these named regular files from the pinned official archive.
        check(file_sha(source) == pin["archive"], "wrong Lean Linux ARM64 archive")
        prefix = "lean-" + pin["version"] + "-linux_aarch64/"
        subprocess.run(["bsdtar", "-xf", str(source), "-C", str(target),
                        "--strip-components", "1", *[prefix+n for n in pin["files"]]], check=True)
    for name in pin["files"]:
        (target / name).chmod(0o755 if name.startswith("bin/") else 0o644)
    admission.check_tools(target)


def check_system(boot, *, image=None, archive=None):
    """A detached filesystem or a stale embedded archive invalidates every comparison."""
    with rootfs.mounted(boot, image=image, archive=archive) as (_, proof):
        equal(proof["sha256"], Catalog().rootfs, "unexpected embedded rootfs")
        return proof


def settings(role, rows, nonce, providers, boot, frozen):
    learn = role == "learn"
    check(learn == (frozen is None), "frozen learning receipt required only for evaluation")
    corpus, selection = trial_locks(role)
    cfg = {"schema": 2, "run": nonce, "boot_image": boot, "role": role,
           "runtime": implementation(), "selection": selection, "corpus": corpus,
           "legacy": LEGACY, "providers": providers,
           "cases": [public(row, learn) for row in rows]}
    if learn:
        cfg["primary"] = 100
        cfg["reference"] = read_json(HERE / "observed.json")
    else:
        policy.decode(frozen["policy"])
        check(frozen["runtime"] == cfg["runtime"] and frozen["boot_image"] == boot,
              "source or boot image changed since learning")
        cfg.update(policy=frozen["policy"], learned=experiment.identity(frozen))
    return cfg


def keyboard(more=""):
    return {"version": 1, "steps": [{"op": "wait", "ms": 2000}, *bundle.typed(COMMAND + more),
                                    {"op": "wait", "ms": 1000}]}


def prepare(work, role, objects, cache, tools, frozen, boot):
    data = Catalog(role)
    equal(bundle.boot_digest(), boot, "image changed before packing")
    rows = data.rows(role)
    work.mkdir(mode=0o700, parents=True)
    payload = work / "payload"
    pool = bundle.stage(payload, rows, data.providers, data.extract(cache, objects))
    copy_scripts(payload, role == "learn")
    if role == "learn":
        stage_tools(tools, payload / "proof")
    cfg = settings(role, rows, secrets.token_hex(32), pool, boot, frozen)
    write_json(payload / "trial.json", cfg)
    bundle.disk(work, payload, 1000)
    equal(read_json(work / "input.json"), keyboard(), "unknown trial command")
    write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    return experiment.identity(cfg)


def files(work, boot, frozen):
    """Reject injected modules as well as omitted or altered dependencies."""
    payload = work / "payload"
    path = payload / "trial.json"
    cfg = read_json(path)
    role = cfg["role"]
    data = Catalog(role)
    rows = data.rows(role)
    providers = {name: data.providers[name]["sha256"] for name in cfg["providers"]}
    expected = settings(role, rows, cfg["run"], providers, boot, frozen)
    check(path.read_bytes() == encode(expected), "changed inputs or learning source")
    indexes = validate(work, cfg, rows, data.providers)
    return cfg, rows, indexes


def validate(work, cfg, rows, catalog):
    payload = work / "payload"
    role, providers = cfg["role"], cfg["providers"]
    check((payload / "trial.json").read_bytes() == encode(cfg), "changed payload config")
    equal(read_json(work / "input.json"), keyboard(), "changed trial command")
    allowed = {"trial.json", *["bin/" + row["command"] for row in rows]}
    allowed.update("tools/" + soname(name) for name in cfg.get("tools", {}))
    allowed_code = scripts(role == "learn")
    if role == "clock-sample":
        allowed_code["guest.py"] = HERE / "timed_guest.py"
    for name, src in allowed_code.items():
        check(file_sha(payload / name) == file_sha(src), "modified guest code")
        allowed.add(name)
    if role == "learn":
        admission.check_tools(payload / "proof")
        allowed.update("proof/" + f for f in admission.inventory()["files"])
    if "data" in cfg:
        check(role == "execute", "data requires a single execution")
        files = cfg["data"]["files"]
        resources.validate(files)
        allowed.update("share/" + name for name in files)
    allowed.update("pool/" + sha + "/" + name for name, sha in providers.items())
    dirs = {str(parent) for f in allowed for parent in Path(f).parents if str(parent) != "."}
    target = {}
    for item in payload.rglob("*"):
        check(not item.is_symlink(), "linked payload item")
        target[item.relative_to(payload).as_posix()] = item.is_dir()
    equal(target, {**dict.fromkeys(allowed, False), **dict.fromkeys(dirs, True)},
          "unexpected input on the disk")
    if "data" in cfg:
        resources.verify_files(str(payload / "share") + "/", cfg["data"]["files"])
    _, indexes = experiment.files(str(payload), cfg, catalog)
    return indexes


def local_program(executable):
    return {"command": soname(executable.name), "file": executable, "sha256": file_sha(executable)}


def local_sources(executable, libraries, depots, tools=()):
    """Resolve only declared imports in explicitly supplied flat SONAME directories."""
    entry = local_program(executable)
    sources = {}
    for path in libraries:
        sha = file_sha(path)
        name, _ = dynamic(path.read_bytes())
        check(name and name not in sources, "missing or duplicate SONAME")
        sources[soname(name)] = {"file": path, "sha256": sha}
    for directory in depots:
        check(directory.is_dir() and not directory.is_symlink(), "not a dependency directory")
    queue = [lib for obj in (entry, *tools) for lib in dynamic(pinned(obj))[1]]
    seen = set()
    while queue:
        name = queue.pop()
        if name in seen:
            continue
        seen.add(name)
        for directory in depots:
            path = directory / soname(name)
            if path.exists() or path.is_symlink():
                check(name not in sources, "ambiguous provider " + name)
                sources[name] = {"file": path, "sha256": file_sha(path)}
        if name in sources:
            actual, imports = dynamic(pinned(sources[name]))
            check(actual == name, "provider SONAME mismatch")
            queue.extend(imports)
    unused = sorted(set(sources) - seen)
    check(not unused, "explicit library outside DT_NEEDED closure: " + ", ".join(unused))
    return entry, sources


def pinned(item):
    raw = item["raw"] if "raw" in item else item["file"].read_bytes()
    check(digest(raw) == item["sha256"], "input changed")
    return raw


def tool_table(tools):
    return {item["command"]: item["sha256"] for item in tools}


def stage_program(folder, entry, tools, sources):
    # The initial command always has an absolute path. Only explicitly
    # supplied companion commands are searchable by its descendants.
    names = {entry["command"], *(item["command"] for item in tools)}
    check(len(names) == 1 + len(tools), "duplicate command")
    providers = bundle.stage(folder, [entry, *tools], sources, pinned)
    if tools:
        private = folder / "tools"
        private.mkdir()
        for item in tools:
            name = soname(item["command"])
            (folder / "bin" / name).rename(private / name)
    return providers


def deploy(work, frozen, entry, sources, tools):
    """One new ELF. No expected results or trial mechanism accompany it."""
    check(frozen["boot_image"] == bundle.boot_digest() and frozen["runtime"] == implementation(),
          "frozen policy belongs to another image")
    policy.decode(frozen["policy"])
    work.mkdir(mode=0o700, parents=True)
    folder = work / "payload"
    providers = stage_program(folder, entry, tools, sources)
    copy_scripts(folder, False)
    cfg = {"role": "launch", "program": entry["command"], "sha256": entry["sha256"],
           "policy": frozen["policy"], "providers": providers,
           "boot_image": frozen["boot_image"], "learned": experiment.identity(frozen)}
    if tools:
        cfg["tools"] = tool_table(tools)
    write_json(folder / "trial.json", cfg)
    bundle.disk(work, folder, None)
    return ("run python3.11 -I -S -B /opt/kagiroi/pkg/trial/guest.py launch "
            "/opt/kagiroi/pkg/trial/bin/" + cfg["program"])
