"""Publish one real, freshly compiled registry dependency that needs a read-only boot input."""
import hashlib
import os
from pathlib import Path
import re
import struct

PACKAGE = "serde_derive@1.0.228"


class PendingMacro(Exception):
    def __init__(self, program, cargo):
        self.program = program
        self.cargo = cargo


def needed(messages, target, cargo, failed):
    if not failed:
        return
    artifacts = {}
    blocked = set()
    for event in messages:
        if (event.get("reason") == "compiler-artifact" and not event.get("fresh", True)
                and event["target"].get("kind") == ["proc-macro"]
                and event["target"].get("name") == "serde_derive"
                and event["package_id"] == "registry+https://github.com/rust-lang/crates.io-index#"+PACKAGE
                and event["target"]["src_path"] == "/opt/kagiroi/s3-vendor/serde_derive-1.0.228/src/lib.rs"):
            for file in event["filenames"]:
                p = Path(file)
                if (p.is_relative_to(target) and p.parent.name == "deps"
                        and re.fullmatch(r"libserde_derive-[0-9a-f]{16}\.so",p.name)):
                    artifacts[str(p)] = p
        if event.get("reason") == "compiler-message" and event["message"].get("level") == "error":
            match = re.search(r"(/tmp/k237-s3/target/[^:\s]+/libserde_derive-[0-9a-f]{16}\.so): failed to map segment from shared object",event["message"]["message"])
            if match:
                blocked.add(match[1])
    selected = blocked.intersection(artifacts)
    if len(selected) == 1:
        output = artifacts[selected.pop()]
        if (Path("/opt/kagiroi/s3-proc-macros") / output.name).is_file():
            raise RuntimeError("Cargo still selected a writable serde derive path with its read-only input present")
        raise PendingMacro(output,cargo)


def profile_digest(driver_digest, lock_digest):
    return hashlib.sha256(driver_digest + lock_digest).digest()


def fresh_pin(record, driver_digest, lock_digest):
    """Expected output, never a module to load or an attestation of a run."""
    if (type(record) is not dict
            or set(record) != {"profile_sha256", "package", "filename", "bytes", "sha256"}
            or record["profile_sha256"] != profile_digest(driver_digest, lock_digest).hex()
            or record["package"] != PACKAGE
            or type(record["filename"]) is not str
            or not re.fullmatch(r"libserde_derive-[0-9a-f]{16}\.so", record["filename"])
            or type(record["bytes"]) is not int or not 64 <= record["bytes"] <= 24 << 20
            or type(record["sha256"]) is not str or not re.fullmatch("[0-9a-f]{64}", record["sha256"])
            or record["sha256"] == "0" * 64):
        raise ValueError("invalid fresh codegen macro pin")
    return record.copy()


def publish(tools, error, stage, lock):
    program = error.program
    size = program.stat().st_size
    if not 64 <= size <= 24 << 20:
        raise ValueError("dependency exceeds fixed import size")
    with program.open("rb") as source:
        header = source.read(64)
        if header[:7] != b"\x7fELF\x02\x01\x01" or struct.unpack_from("<HH",header,16) != (3,183):
            raise ValueError("dependency is not an AArch64 shared object")
    digest = tools.digest(program)
    dest = Path("/tmp/.kagiroi-candidate")
    if dest.exists():
        raise ValueError("candidate already exists")
    program.rename(dest)
    with dest.open("rb") as stream:
        os.fsync(stream.fileno())
    tools.assert_no_children()
    lock_digest = tools.digest(lock)
    profile = profile_digest(tools.digest(tools.__file__), lock_digest)
    tools.write_record(struct.pack("<8s3IQ",b"K237MAC2",os.getpid(),error.cargo,stage,size)
        + lock_digest + digest + profile + program.name.encode("ascii"))
