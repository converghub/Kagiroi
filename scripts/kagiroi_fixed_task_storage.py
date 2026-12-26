"""Two fixed Mac disk images for Task experiments. Only the work image is handed to a worker.

Invoke via kagiroi_storage_budget.py fixed-task. Images are local, single-file UDRW
volumes. The two capacities include their filesystem metadata. Shared assets that are
placed in work/shared count once. A workload must keep every writer on these volumes.
"""
import argparse
import base64
import contextlib
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import sys

MIB = 1 << 20
HOST_METADATA_RESERVE = MIB
HDIUTIL = "/usr/bin/hdiutil"
AREAS = ("shared", "lanes.noindex", "qemu", "candidate", "build", "consult", "cli", "tmp", "logs")
ROLES = ("work", "recovery")


def hdi(*args, plist=False):
    command = [HDIUTIL, *map(str, args)]
    if plist:
        command.append("-plist")
    result = subprocess.run(command, check=True, stdout=subprocess.PIPE,
                            stdin=subprocess.DEVNULL, timeout=180)
    return plistlib.loads(result.stdout) if plist else None


def safe_root(root):
    if root != root.resolve() or not root.is_dir():
        raise ValueError("fixed_task_root_invalid")
    st = root.stat()
    if st.st_uid != os.geteuid() or st.st_mode & 0o077:
        raise ValueError("fixed_task_root_not_private")


@contextlib.contextmanager
def locked(root):
    safe_root(root)
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def mounts(root):
    found = {}
    for image in hdi("info", plist=True)["images"]:
        name = Path(image["image-path"]).resolve()
        if name not in [root / (role + ".dmg") for role in ROLES]:
            continue
        role = name.stem
        entities = image["system-entities"]
        if (role in found or len(entities) != 1 or image.get("writeable") is not True or image.get("shadow-path")
                or Path(entities[0].get("mount-point", "")).parent != Path("/Volumes")
                or not re.fullmatch(r"/dev/disk[0-9]+(?:s[0-9]+)?", entities[0]["dev-entry"])):
            raise ValueError("fixed_task_attachment_mismatch")
        found[role] = (entities[0]["dev-entry"], Path(entities[0]["mount-point"]))
    return found


def create(root, limit, recovery):
    if any(n % MIB or n < 8 * MIB for n in (recovery, limit - recovery - HOST_METADATA_RESERVE)):
        raise ValueError("image sizes must each be whole MiB and at least 8 MiB")
    if root != root.resolve():
        raise ValueError("fixed_task_root_invalid")
    root.mkdir(mode=0o700)  # Never overwrite an existing experiment.
    with locked(root):
        for role, size in zip(ROLES, (limit - recovery - HOST_METADATA_RESERVE, recovery)):
            image = root / (role + ".dmg")
            hdi("create", "-sectors", size // 512, "-fs", "Case-sensitive HFS+",
                "-layout", "NONE", "-type", "UDIF", "-nospotlight",
                "-volname", "Kagiroi-" + role, image)
            os.chmod(image, 0o600)
            if image.stat().st_size != size:
                raise ValueError("fixed_task_image_size_mismatch")
        with (root / "policy.json").open("x") as stream:
            json.dump({"schema": "kagiroi.fixed_task_storage.v1", "limit_bytes": limit,
                       "recovery_bytes": recovery}, stream)
            stream.flush()
            os.fsync(stream.fileno())


def inspect(root):
    safe_root(root)
    policy_path = root / "policy.json"
    metadata = policy_path.lstat()
    if (not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
            or metadata.st_size > 4096 or metadata.st_uid != os.geteuid()):
        raise ValueError("fixed_task_policy_invalid")
    with policy_path.open() as stream:
        policy = json.load(stream)
    if (not isinstance(policy, dict) or set(policy) != {"schema", "limit_bytes", "recovery_bytes"}
            or policy["schema"] != "kagiroi.fixed_task_storage.v1"
            or any(type(policy[k]) is not int for k in ("limit_bytes", "recovery_bytes"))
            or policy["recovery_bytes"] < 8 * MIB
            or policy["limit_bytes"] - policy["recovery_bytes"] - HOST_METADATA_RESERVE < 8 * MIB):
        raise ValueError("fixed_task_policy_invalid")
    observed = {}
    attached = mounts(root)
    for role in ROLES:
        image = root / (role + ".dmg")
        st = image.lstat()
        expected = policy["recovery_bytes"]
        if role == "work":
            expected = policy["limit_bytes"] - expected - HOST_METADATA_RESERVE
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size != expected:
            raise ValueError("fixed_task_image_changed")
        observed[role] = {"bytes": st.st_size, "allocated_bytes": st.st_blocks * 512,
                          "mounted": role in attached}
        if role in attached:
            directory = attached[role][1]
            observed[role]["mount_point"] = str(directory)
            if directory.is_symlink() or directory.stat().st_dev == root.stat().st_dev:
                raise ValueError("fixed_task_mount_lost")
            fs = os.statvfs(directory)
            observed[role]["available_bytes"] = fs.f_bavail * fs.f_frsize
    total = sum(entry["allocated_bytes"] for entry in observed.values())
    expected_names = {"policy.json", *(role + ".dmg" for role in ROLES)}
    if set(item.name for item in root.iterdir()) != expected_names:
        raise ValueError("unexpected_fixed_task_host_entry")
    metadata = sum(path.lstat().st_blocks * 512 for path in [root, root / "policy.json"])
    if total + metadata > policy["limit_bytes"]:
        raise ValueError("fixed_task_image_allocation_exceeded")
    return dict(policy, images=observed, image_allocated_bytes=total,
                allocated_block_sum_bytes=total + metadata,
                role="local_storage_measurement", acceptance_eligible=False, release_proof=False)


def attach(root):
    with locked(root):
        state = inspect(root)
        for role in ROLES:
            if state["images"][role]["mounted"]:
                continue
            image = root / (role + ".dmg")
            info = hdi("imageinfo", image, plist=True)
            if info.get("Format") != "UDRW":
                raise ValueError("fixed_task_image_format_invalid")
            hdi("attach", "-nobrowse", "-owners", "on", image)
        state = inspect(root)
        if not all(entry["mounted"] for entry in state["images"].values()):
            raise ValueError("fixed_task_mount_missing")
        for volume in state["images"].values():
            os.chmod(volume["mount_point"], 0o700)
        work = Path(state["images"]["work"]["mount_point"])
        for name in AREAS:
            area = work / name
            if area.is_symlink() or area.resolve() != area:
                raise ValueError("fixed_task_area_invalid")
            area.mkdir(exist_ok=True, mode=0o700)
            require_area(work, area)
        return state


def require_area(volume, path):
    path = Path(path)
    if (not volume.is_mount() or path.resolve(strict=True) != path
            or path != volume and volume not in path.parents
            or path.stat().st_dev != volume.stat().st_dev):
        raise ValueError("fixed_task_write_outside_volume")


def detach(root):
    with locked(root):
        for device, _ in mounts(root).values():
            hdi("detach", device)  # Busy writers keep their volume. Never force.
        return inspect(root)


def checkpoint(root, task, record=None, expected=None):
    spec = importlib.util.spec_from_file_location("task_checkpoint",
        Path(__file__).with_name("kagiroi_task_checkpoint.py"))
    journal = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(journal)
    with locked(root):
        recovery = inspect(root)["images"]["recovery"]
        if not recovery["mounted"]:
            raise ValueError("fixed_task_recovery_not_mounted")
        mount = Path(recovery["mount_point"])
        directory = mount / "checkpoints"
        directory.mkdir(exist_ok=True, mode=0o700)
        require_area(mount, directory)
        return journal.access(directory, task, record=record, expected=expected)


def sync_from_ledger(root, store, update, access):
    """Publish a restore point supplied by the host dispatcher from its verified ledger."""
    task = update["task_id"]
    with locked(root):
        images = inspect(root)["images"]
        if not all(image["mounted"] for image in images.values()):
            raise ValueError("fixed_task_mount_missing")
        require_area(Path(images["work"]["mount_point"]), store)
        volume = Path(images["recovery"]["mount_point"])
        directory = volume / "checkpoints"
        directory.mkdir(exist_ok=True, mode=0o700)
        require_area(volume, directory)
        try:
            previous = access(directory, task)
        except FileNotFoundError:
            previous = None
        resolved = update.pop("settled_operation")
        bundle = update.pop("bundle_base64url")
        content = base64.b64decode(bundle + "=" * (-len(bundle) % 4), altchars=b"-_", validate=True)
        update["artifact"] = {"content_b64": base64.b64encode(content).decode(),
                              "bytes": len(content), "sha256": hashlib.sha256(content).hexdigest()}
        if previous:
            old = previous["record"]
            # A committed pre-upgrade slot is still valid at the same sequence.
            # The next ledger change publishes the full advice in the new format.
            comparable = dict(update)
            if "consultation" not in old:
                comparable.pop("consultation", None)
            elif "question" not in old["consultation"] and "consultation" in comparable:
                comparable["consultation"] = {k: v for k, v in comparable["consultation"].items() if k != "question"}
            if old == comparable:
                return
        access(directory, task, record=update, expected=previous["generation"] if previous else 0,
               resolved=resolved)


def main(argv, add_limit):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    for action in ("create", "attach", "status", "detach", "checkpoint", "resume", "recovery-decision"):
        command = commands.add_parser(action)
        command.add_argument("root", type=Path)
        if action == "create":
            add_limit(command)
            command.add_argument("--recovery-bytes", type=int, required=True)
        if action in ("checkpoint", "resume", "recovery-decision"):
            command.add_argument("task_id")
        if action == "checkpoint":
            command.add_argument("--expected-generation", type=int, required=True)
    args = parser.parse_args(argv)
    if args.action in ("checkpoint", "resume", "recovery-decision"):
        record = None
        if args.action == "checkpoint":
            data = sys.stdin.buffer.read(256 * 1024 + 1)
            if len(data) > 256 * 1024:
                raise ValueError("checkpoint_input_too_large")
            record = json.loads(data)
            if not isinstance(record, dict):
                raise ValueError("checkpoint_record_invalid")
        result = checkpoint(args.root, args.task_id, record, getattr(args, "expected_generation", None))
        if args.action == "recovery-decision":
            spec = importlib.util.spec_from_file_location("task_recovery",
                Path(__file__).with_name("kagiroi_task_recovery.py"))
            recovery = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(recovery)
            packet = sys.stdin.buffer.read(65537)
            if len(packet) > 65536:
                raise ValueError("recovery_observation_too_large")
            result = recovery.decide(result, json.loads(packet))
        print(json.dumps(result, sort_keys=True))
        return 0
    if args.action == "create":
        create(args.root, args.limit_bytes, args.recovery_bytes)
    result = {"attach": attach, "detach": detach}.get(args.action, inspect)(args.root)
    print(json.dumps(result, sort_keys=True))
    return 0
