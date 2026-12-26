"""Reconstruct S3 feature claims without loading the guest repair engine."""
import functools
import json
import operator
from pathlib import Path
import re
import runpy
import sys

ROOT = Path(__file__).resolve().parents[3]
LAB = runpy.run_path(str(ROOT / "scripts/kagiroi_guest_evolution.py"))
sha, require, equal = (LAB[k] for k in ("sha", "require", "equal"))
DATA_FRAGMENTS = 8
DOMAIN = range(1, 1 << DATA_FRAGMENTS)
SEED = b"KGS3UP1:seed"


def examine(program):
    # Two distinct inputs give identical observations exactly when their
    # difference is in the null space and wholly inside the missing set.
    null = [v for v in DOMAIN if all((row & v).bit_count() % 2 == 0 for row in program)]
    covered = sum(1 << m for m in DOMAIN if not any(m & v == v for v in null))
    if not null:
        return covered, None, None
    first = min(null, key=lambda v: (v.bit_count(), v))
    # At the minimum weight a lost set contains only itself as a possible
    # nonzero null vector. Score via dot products, not guest elimination.
    peers = [v for v in null if v.bit_count() == first.bit_count()]
    score = lambda row: (-sum((row & v).bit_count() % 2 for v in peers), row.bit_count(), row)
    best = min((row for row in DOMAIN if (row & first).bit_count() % 2), key=score)
    return covered, first, best


def validate_joint(program):
    # Generate the codewords by XORing columns, independently of the
    # guest's solver. Their supports are the minimal observations which
    # could conceal a given input difference.
    words = list(range(256))
    for i, row in enumerate(program):
        if i >= 8:
            distance, missing = min((words[v].bit_count(), v) for v in DOMAIN)
            # Walsh coefficients count even minus odd intersections with
            # all the closest codewords. Minimize this value to separate
            # the most pairs, then minimize XOR cost and instruction.
            scores = [int(value.bit_count() == distance) for value in words]
            for col in (1, 2, 4, 8, 16, 32, 64, 128):
                for j in range(256):
                    if not j & col:
                        a, b = scores[j], scores[j | col]
                        scores[j], scores[j | col] = a+b, a-b
            chosen = min((scores[r], r.bit_count(), r) for r in DOMAIN if (r & missing).bit_count() % 2)
            require(row == chosen[-1], "unexpected repair-loss instruction")
        if i == len(program)-1:
            prior = words
        bit = 1 << (8+i)
        cols = [bit if row & (1 << j) else 0 for j in range(8)]
        extension = [0] * 256
        for v in DOMAIN:
            extension[v] = extension[v & (v-1)] ^ cols[(v & -v).bit_length()-1]
        words = [a | b for a,b in zip(words, extension)]
    # A new codeword entirely inside the *old* loss set means two inputs
    # are still indistinguishable. Include all 255 cases, not just the target.
    mask = sum(1 << m for m in DOMAIN if not any(words[v] & prior[m] == words[v] for v in DOMAIN))
    lost = prior[missing] >> 8
    require(lost and mask & (1 << missing) and all(words[v] & prior[v] == prior[v] for v in DOMAIN),
            "no gain or lost protection")
    return missing, dict(lost=f"{lost:x}", before="0"*64, after=f"{mask:064x}", missing_total=distance)


def parity_bytes(data, program):
    size = (len(data)+7)//8
    data = data.ljust(8*size, b"\0")
    return bytes(functools.reduce(operator.xor, (data[i*size+j] for i in range(8) if mask & (1 << i)))
                 for mask in program for j in range(size))


def tag(program):
    return b"KGS3FX1:" + program.hex().encode() if program else SEED


def verify(record, challenge, tree, files, pid, replay, extend=False):
    require(re.fullmatch("[a-f0-9]{32}", challenge) and type(pid) is int and pid > 0
            and type(replay) is bool and type(extend) is bool and not (extend and replay),
            "invalid feature context")
    raw = record["program"]
    require(type(raw) is str and len(raw) <= 65536 and re.fullmatch("(?:[0-9a-f]{2})+", raw), "invalid feature code")
    program = bytes.fromhex(raw)
    joint = len(program) > 8
    require(replay or extend == joint, "wrong feature requirement")
    for i, instruction in enumerate(program[:8]):
        before, missing, chosen = examine(program[:i])
        require(instruction == chosen, "unexpected recovery instruction")
    after, _, _ = examine(program[:8])
    require(after & before == before and (after ^ before) & (1 << missing),
            "no new capability or lost previous capability")
    parent = program if replay else program[:-1]
    extra = {}
    if joint:
        missing, extra["joint"] = validate_joint(program)
        before = after
        require(before.bit_count() == 255, "data-only regression")
    launch = LAB["DRIVER"]
    require(launch.count(SEED) == 1, "ambiguous launcher")
    previous = launch.replace(SEED, tag(parent))
    wanted = launch.replace(SEED, tag(program))
    require(tree == LAB["tree"]({**files, LAB["LAUNCHER"]:sha(wanted)}), "other feature edits")
    parity = parity_bytes(wanted, program)
    key = bytes.fromhex(sha(challenge.encode() + program))
    attempts = [] if replay else [[parent.hex(), "insufficient", parent.hex()],
                                  [raw, "invalid", parent.hex()]]
    attempts.append([raw, "verified", raw])
    recovery = None
    if not replay:
        size = (len(wanted)+7)//8
        retained = bytearray(wanted.ljust(8*size, b"\0"))
        for j in range(8):
            if missing & (1 << j):
                retained[j*size:(j+1)*size] = bytes(size)
        recovery = dict(program=parent.hex(), missing=int(bool(parent)), output=sha(key[::-1]+previous+key),
                        attempts=[[parent.hex(), "verified", parent.hex()]], retained=sha(retained))
    elapsed = record["elapsed_ns"]
    require(type(elapsed) is list and len(elapsed) == 3 and all(type(t) is int and t > 0 for t in elapsed)
            and sum(elapsed) <= LAB["BUDGET"], "feature budget exceeded")
    expected = dict(schema="kagiroi.self_host.recovery.v2" if joint else "kagiroi.self_host.recovery.v1",
                    objective="new_feature", **extra,
                    replay=replay, challenge=challenge, pid=pid, parent=parent.hex(),
                    program=raw, missing=missing, previous=sha(previous), launcher=sha(wanted),
                    probe=sha(key + launch + key[::-1]), before=f"{after if replay else before:064x}",
                    after=f"{after:064x}", parity_sha256=sha(parity), parity_bytes=len(parity),
                    attempts=attempts, recovery=recovery, elapsed_ns=elapsed, original_tree=LAB["tree"](files))
    equal(record, expected)
    return dict(**expected, ticket=tag(program).decode(), coverage=after.bit_count(),
                previous_coverage=(after if replay else before).bit_count(),
                acceptance_eligible=False, release_proof=False)


if __name__ == "__main__":
    data = sys.stdin.buffer.read(65537)
    require(len(data) <= 65536, "oversized feature journal")
    request = json.loads(data)
    result = verify(request["record"], request["challenge"], request["tree"],
                    LAB["source_manifest"](), request["pid"], request["replay"], request.get("extend", False))
    print(json.dumps(result, separators=(",", ":"), allow_nan=False))
