"""A concrete, replayable Lean obligation for each proposed extension."""

import hashlib
import json
import os
import re
import string
import subprocess

from probe import ROOT, digest, encode, read
from resolve import MODES
from evolution.policy import decode

HERE = os.path.dirname(os.path.abspath(__file__))
THEOREMS = ("encoded", "extendsParent", "instructions", "bounded", "priorities",
            "improves", "localLimits", "infer", "rollback", "vectorAgrees", "vectorBounded",
            "noRegression", "realTimerRoute", "independentFamilies", "streamDirection",
            "unchangedIdentity")
CLEAN = "".join(f"'Evolution.{name}' does not depend on any axioms\n"
                for name in THEOREMS).encode("ascii")
PROJECTION_THEOREMS = ("unique", "agreement", "stages", "coefficients", "readDifference",
                       "wrappedDifference", "target", "preserveOther", "preserveDescription")
PROJECTION_CLEAN = "".join(f"'Projection.{name}' does not depend on any axioms\n"
                           for name in PROJECTION_THEOREMS).encode("ascii")
REPLAY = b"replaying Admission with --fresh\n"
FILES = "a9ccd1fbac6f9310a1d1dfcbf17fade733a457e817955a7c4ea5287d12b6235f"


def inventory():
    raw = read(HERE + "/lean_files.json")
    if digest(raw) != FILES:
        raise ValueError("unrecognized Lean inventory")
    return json.loads(raw)


def check_tools(directory):
    """Hash the executable, import tree and shared objects, including licenses."""
    expected = inventory()["files"]
    actual = {}
    for root, children, files in os.walk(directory):
        if any(os.path.islink(os.path.join(root, item)) for item in children):
            raise ValueError("link in compiler tree")
        for name in files:
            path = os.path.join(root, name)
            if os.path.islink(path) or not os.path.isfile(path):
                raise ValueError("compiler member is not a regular file")
            with open(path, "rb") as f:
                actual[os.path.relpath(path, directory)] = hashlib.file_digest(f, "sha256").hexdigest()
    if actual != expected:
        raise ValueError("compiler inventory mismatch")


def extends(x, y):
    return len(x) == len(y) and all(not a or b for a, b in zip(x, y))


def render(parent, child, before, after, replay, transcript):
    """No executable names, messages or arbitrary proof fragments are inserted."""
    if (not isinstance(transcript, str) or not re.fullmatch("[0-9a-f]{64}", transcript)
            or not 0 < len(before) == len(after) == len(replay) <= 256
            or not all(type(x) is bool for row in (before, after, replay) for x in row)):
        raise ValueError("invalid proof parameters")
    index = next((i for i, (a, b) in enumerate(zip(before, after)) if b and not a), None)
    if index is None or not extends(before, after) or not extends(after, replay):
        raise ValueError("no repeatable strict improvement")
    code = decode(child)
    old = decode(parent)

    def vector(data):
        return ", ".join(str(x).lower() for x in data)

    template = string.Template(read(HERE + "/Rule.lean.in").decode("utf-8"))
    return template.substitute(
        PARENT=vector(old), OLDMODE=MODES.index(parent["mode"]),
        OLDCPU=str(parent["cpu_hint"]).lower(), DIGEST=transcript,
        OCTETS=vector(code), MODE=MODES.index(child["mode"]),
        CPU=str(child["cpu_hint"]).lower(), WORD=int.from_bytes(code, "big"),
        COUNTERS=str(bool(code[1])).lower(), PRIORITIES=str(bool(code[4])).lower(),
        BEFORE=vector(before), AFTER=vector(after), REPLAY=vector(replay),
        INDEX=index).encode("utf-8")


def check(source, tools=ROOT + "/proof", *, projection=False):
    """Use a new private directory for every invocation, including negative tests."""
    import tempfile
    lib = tools + "/lib/lean"
    env = {"HOME": "/home", "PATH": "/usr/bin:/bin", "TERM": "dumb",
           "TZ": "UTC", "LC_ALL": "C", "LD_LIBRARY_PATH": lib,
           "LEAN_PATH": lib, "LEAN_SYSROOT": tools, "LEAN_NUM_THREADS": "1", "TMPDIR": "/tmp"}
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="admit-") as folder:
        path = folder + "/Admission.lean"
        obj = folder + "/Admission.olean"
        with open(path, "xb") as stream:
            stream.write(source)
        p = subprocess.run([tools + "/bin/lean", "-j1", "-M512", "--root=" + folder,
                            "-o", obj, path], env=env, cwd=folder, timeout=55,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if read(path) != source:
            raise ValueError("proof source changed")
        receipt = {"source": digest(source), "tools": FILES, "exit": p.returncode,
                   "stdout": digest(p.stdout), "stderr": digest(p.stderr)}
        if p.returncode or p.stdout != (PROJECTION_CLEAN if projection else CLEAN) or p.stderr:
            return {**receipt, "failure": (p.stderr + p.stdout)[:600].decode("utf-8", "replace")}
        if os.path.islink(obj) or not os.path.isfile(obj) or not 0 < os.stat(obj).st_size <= 4 << 20:
            raise ValueError("invalid Lean artifact")
        artifact = digest(read(obj))
        # Import from freshly produced bytes in this private directory.
        # Replay starts with an empty environment, with the same Lean kernel.
        # No build cache, Lake project or host service is used.
        run = subprocess.run([tools + "/bin/leanchecker", "--fresh", "--verbose", "Admission"],
                             env={**env, "LEAN_PATH": folder + ":" + lib},
                             cwd=folder, timeout=55, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if read(path) != source or digest(read(obj)) != artifact:
            raise ValueError("proof changed during replay")
        replay = {"exit": run.returncode, "stdout": digest(run.stdout), "stderr": digest(run.stderr)}
        receipt.update(olean=artifact, replay=replay)
        if run.returncode or run.stdout != REPLAY or run.stderr:
            receipt["failure"] = (run.stderr + run.stdout)[:600].decode("utf-8", "replace")
        return receipt


def accepted(source, receipt, *, projection=False):
    if not isinstance(receipt, dict):
        return False
    expected = {"source": digest(source), "tools": FILES, "exit": 0,
                "stdout": digest(PROJECTION_CLEAN if projection else CLEAN),
                "stderr": digest(b""), "olean": receipt.get("olean"),
                "replay": {"exit": 0, "stdout": digest(REPLAY), "stderr": digest(b"")}}
    return (isinstance(expected["olean"], str) and re.fullmatch("[0-9a-f]{64}", expected["olean"])
            is not None and expected["olean"] != digest(b"") and encode(receipt) == encode(expected))
