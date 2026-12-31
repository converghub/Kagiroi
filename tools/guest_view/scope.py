"""Data that a guest inspector may export from a *new*, offline appliance.

The agent cannot supply paths, regular expressions or commands to the probe.
The host enforces this scope again. No host path is derived from a guest path.
"""
import re

SCHEMA = "kagiroi.guest.view.v1"
SUMMARY = "kagiroi.guest.summary.v1"
DIAGNOSTIC = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}
PUBLIC = ("/bin", "/usr", "/usr/bin", "/usr/lib", "/lib", "/lib/aarch64-linux-gnu",
          "/usr/lib/aarch64-linux-gnu", "/usr/share", "/usr/share/doc")
READABLE = ("/etc/os-release", "/etc/debian_version", "/usr/lib/os-release",
            "/proc/meminfo")
MAX_TEXT = 8192
MAX_PER_DIR = 384
MAX_SAMPLES = 90
STEP_MS = 2000
# libraryOS/common/src/spawn_policy.rs, abi/src/proc.rs
RESERVED = {1: "OrchestratorOS", 2: "DisplayOS", 3: "StorageOS", 4: "NetworkOS", 5: "DiagnosticsOS"}
STATES = ("unknown", "running", "runnable", "dormant")
MAX_FILES = len(PUBLIC) * MAX_PER_DIR + 32
MEM_FIELDS = ("MemTotal", "MemFree", "MemAvailable", "Buffers", "Cached", "SwapTotal", "SwapFree")


def simple(name):
    return (isinstance(name, str) and name not in (".", "..")
            and bool(re.fullmatch("[A-Za-z0-9_+][A-Za-z0-9.+_-]{0,127}", name)))


def exposed(path):
    parent, _, name = path.rpartition("/")
    return ((path in ("/", "/etc", "/proc", *PUBLIC, *READABLE))
            or (parent in PUBLIC and simple(name)))


def is_command(path):
    parent, _, name = path.rpartition("/")
    return parent in ("/bin", "/usr/bin") and simple(name) and len(name) <= 64


def sample_id(run, index):
    from hashlib import sha256
    return sha256(("guest-view-v1/" + run + "/" + str(index)).encode("ascii")).hexdigest()
