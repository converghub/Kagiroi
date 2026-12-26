"""Replay the sealed S3 updater journal using local sources and a separate encoder.

stdin is a bounded data record from the guest boot verifier. Never import a
script, name a file, or run a compiler based on a guest-provided string.
The Rust caller binds the result to the actual signed launcher and Task.
"""
import hashlib
import json
from pathlib import Path
import re
import runpy
import sys
import zlib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
G = runpy.run_path(str(ROOT / "apps/guest_service/codex_peer.py"))
KERNEL = runpy.run_path(str(HERE / "kagiroi_self_host_kernel_inputs.py"))
PLAN = runpy.run_path(str(ROOT / "xtask/support/self_host/s3_updater.py"))
TEMPLATE = (ROOT / "apps/guest_service/codex_peer.py").read_bytes()
LAUNCHER = PLAN["LAUNCHER"]
DRIVER = (ROOT / LAUNCHER).read_bytes()
BUDGET = 3_000_000_000
HISTORIES = ([0], [0, 1], [0, 2], [0, 1, 3], [0, 2, 3])
# Reconstruct the ancestry independently of the guest's successor table.
# Every subsequent family preserves the selected one of five scanners.
NATIVE_PROFILES = range(3, 23)
NATIVE_HISTORIES = HISTORIES[:3] + tuple(
    [0, first, *range(3 + (last - 3) % 5, last + 1, 5)]
    for first in (1, 2) for last in NATIVE_PROFILES)
NATIVE_SCHEMA = "kagiroi.self_host.updater.v2"
NATIVE_CHECK = "a9b364340a1e054bf035088c1cbd61e957fb9dac4a5a417083baadfe587a2afa"
FLOOR_CHECK = "c8ccf30186e64724d90e8a51d2fb32d7150d7d2914550e249221b882024f839d"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def encode(data):
    return json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(",", ":"),
                      allow_nan=False).encode()


def equal(actual, expected):
    require(encode(actual) == encode(expected), "unexpected session data")


def value(n):
    require(type(n) is int and 0 <= n <= G["TASK_NS"], "time outside task budget")
    return n


def encode_sample(policy, base, image):
    """Build the transfer without the guest's own encoder."""
    snapshot, reuse = policy
    if base is not None and reuse == "SPLICE":
        def matching(left, right):
            return next((i for i, (a, b) in enumerate(zip(left, right)) if a != b),
                        min(len(left), len(right)))
        prefix = matching(base, image)
        suffix = matching(base[prefix:][::-1], image[prefix:][::-1])
        return (prefix.to_bytes(4, "big") + suffix.to_bytes(4, "big") +
                image[prefix:len(image)-suffix])
    if base is not None and reuse == "DICTIONARY":
        compressor = zlib.compressobj(6, zdict=base[-32768:])
        return compressor.compress(image) + compressor.flush()
    if snapshot == "RAW":
        return image
    return zlib.compress(image, {"Z1": 1, "Z6": 6, "Z9": 9}[snapshot])


def answer(base, target):
    # Independent encoder and byte-level cost, outside the guest's clock.
    choices = []
    for winner, policy in enumerate(G["SOLUTIONS"]):
        body = encode_sample(policy, base, target)
        packets = G["packet_lines"](body)
        size = sum(len(G["line"](p)) for p in packets)
        choices.append((size, len(packets), winner, sha(body)))
    cost, frames, winner, body = min(choices)
    return sha(target), winner, cost, frames, body


def order_of(n, count):
    order = list(range(count))
    if (n < len(PLAN["FILES"])) == bool(n % 2):
        order.reverse()
    return order


def source_manifest():
    project = KERNEL["KernelProject"]()
    files = {str(f): sha((ROOT / f).read_bytes())
             for f in KERNEL["source_paths"](ROOT, project.members)}
    files["Cargo.lock"] = sha((ROOT / project.lock).read_bytes())
    files["Cargo.toml"] = sha(project.manifest().replace(b'path = "../s3-', b'path = "/opt/kagiroi/s3-'))
    require(files[LAUNCHER] == sha(DRIVER), "launcher source drift")
    return files


def tree(files):
    h = hashlib.sha256()
    for name in sorted(files):
        h.update(name.encode() + b"\0" + bytes.fromhex(files[name]))
    return h.hexdigest()


def program(flag):
    return PLAN["program"](TEMPLATE, flag, PLAN["generated"](flag))


def launcher(history):
    require(DRIVER.count(b"KGS3UP1:seed") == 1, "ambiguous boot argument")
    return DRIVER.replace(b"KGS3UP1:seed", PLAN["ticket"](history).encode("ascii"))


def decide(history, proposal, native=False, *, legacy=False):
    require(type(proposal) is list and len(proposal) == 3, "proposal shape")
    flag, digest, scores = proposal
    current = history[-1]
    choices = [current]
    if current == 0:
        choices += [1, 2]
    elif current in (1, 2):
        choices += list(range(3, 8)) if native else [3]
    elif native and current in NATIVE_PROFILES and current + 5 in NATIVE_PROFILES and (not legacy or current < 13):
        choices.append(current + 5)
    require(type(scores) is list and len(scores) == len(choices), "incomplete candidates")
    for row, candidate in zip(scores, choices):
        require(type(row) is list and len(row) == 3 and type(row[0]) is int and row[0] == candidate
                and all(type(n) is int and 0 < n <= 6 * BUDGET for n in row[1:]), "bad training scores")
    winners = []
    for candidate in scores[1:]:
        controls = [scores[0]]
        if current in (1, 2) and candidate[0] >= 4:
            controls.append(scores[1])
        if current in (1, 2) and candidate[0] >= 5:
            controls.append(scores[2])
        if all(candidate[1] < ref[1] and candidate[2] < ref[2] for ref in controls):
            winners.append(candidate)
    best = min(winners, key=lambda r: sum(r[1:]))[0] if winners else current
    equal([flag, digest], [best, sha(program(best))])
    return history if best == current else history + [best]


def repairs(seed, digest, files):
    # Reconstruct the six edits on the reader's checkout independently of
    # private_damage. Only these file digests and locations are admissible.
    pairs = []
    names = PLAN["FILES"]
    require(len(names) == len(set(names)) == 6, "repair inventory")
    for n, name in enumerate(names):
        target = (ROOT / name).read_bytes()
        require(512 <= len(target) <= 65504 and files[name] == sha(target), "repair input drift")
        key = hashlib.sha256("/".join((seed, digest, str(n))).encode("ascii")).digest()
        start = int.from_bytes(key[:4], "little") % (len(target) - 256)
        old = bytearray(target)
        if n == 0:
            old[start] ^= 1
        elif n == 1:
            old[start:start] = key[4:20]
        elif n == 2:
            del old[start:start + 32 + (key[20] & 127)]
        elif n in (3, 4):
            old[start:start + 16] = key[4:20]
            if n == 4:
                old[-32:] = key
        else:
            del old[-1 - int.from_bytes(key[21:23], "big") % (len(target) // 2):]
        require(old != target, "no repair")
        pairs.append((bytes(old), target))
    return pairs


def verify_solution(row, source, reference):
    require(type(row) is list and len(row) == 9, "solution shape")
    _, winner, cost, frames, body = reference
    solution = G["edition"](source, G["SOLUTIONS"][winner])
    equal(row[:5], [winner, cost, frames, sha(solution), body])
    solved, recovered, build, scan = map(value, row[5:])
    require(0 < solved and build + scan <= solved and solved + recovered <= BUDGET,
            "inconsistent repair time")
    return solved + recovered, recovered


def standalone_floor(data):
    # Recompute the occupied bins from scratch outside the native library.
    occupied = set()
    for a, b, c in zip(data, data[1:], data[2:]):
        key = a * 65536 + b * 256 + c
        occupied.add(((key * 2654435761) % 2**32) // 65536)
    return 6 + (len(occupied) + 7) // 8


def replay(record, history, pairs, native=False, floors=None):
    answers = [answer(*pair) for pair in pairs]
    winners = len({ans[1] for ans in answers})
    entries = {0: 0, 1: winners, 2: 4, 3: winners + 6}
    calls = {0: 0, 1: 12, 2: 48, 3: 84}
    # The reference encoder still evaluates every alternative. Independently
    # recover when the splice size proved no zlib encoding could beat it.
    avoided, dictionary_skips = {}, {}
    if native:
        first = G["SOLUTIONS"][0]
        settled = []
        for (old, target), choice in zip(pairs, answers):
            size = len(encode_sample(first, old, target))
            settled.append((size - 6) * 1032 <= len(target))
            if settled[-1]:
                require(choice[1] == 0, "compressed candidate beats the lower bound")
        shortcuts = sum(settled)
        for p in range(4, 8):
            entries[p] = winners + 2 + (1 if shortcuts == 6 else 4)
            calls[p] = 84 - 6 * shortcuts
        if floors is not None:
            dominated, dictionary = [], []
            trials_by_profile = {}
            require(len(floors) == len(pairs), "incomplete floors")
            for (old, target), choice, floor in zip(pairs, answers, floors):
                minimum = 10 + (4 + 2 * (len(target) // 258) + 7) // 8
                encode = encode_sample
                require(old and len(encode(G["SOLUTIONS"][1], old, target)) >= minimum,
                        "dictionary bound exceeds actual encoding")
                splice_cost = G["packet_cost"](encode(first, old, target))[0]
                dictionary.append(splice_cost <= G["packet_cost"](bytes(min(minimum, floor)))[0])
                require(not dictionary[-1] or choice[1] == 0, "invalid dictionary shortcut")
                for policy in G["SOLUTIONS"][2:]:
                    require(len(encode_sample(policy, old, target)) >= floor,
                            "standalone floor exceeds compressed output")
                # The full search ranks (cost, frames, index). A tie goes
                # to the first two alternatives, even under base64 padding.
                prior = min(G["packet_cost"](encode_sample(policy, old, target))[0]
                            for policy in G["SOLUTIONS"][:2])
                dominated.append(prior <= G["packet_cost"](bytes(floor))[0])
                require(not dominated[-1] or choice[1] < 2, "invalid standalone shortcut")
            for p in range(8, 13):
                trials = [1 if p != 8 and early else 2 if skip else 4
                          for early, skip in zip(settled, dominated)]
                entries[p] = winners + 2 + max(trials)
                calls[p] = 1 + 36 + 2 * sum(trials)
                avoided[p] = 4 * trials.count(2)
                trials_by_profile[p] = trials
                # Prefix and suffix survive the initial load. The prepared
                # family also retains the already compiled first codec.
                improved = [1 if skip else n for n, skip in zip(trials, dictionary)]
                for child in range(p+5, NATIVE_PROFILES.stop, 5):
                    entries[child] = 2 + max(improved)
                    calls[child] = 38 + int(child >= 18) + 2 * sum(improved)
                    avoided[child] = avoided[p]
                    dictionary_skips[child] = 2 * (improved.count(1) - trials.count(1))
                    trials_by_profile[child] = improved
            trial_counts = [trials_by_profile[history[j]][n % 6]
                            for n in range(12) for j in order_of(n, len(history)) if j >= 3]
            expected = dict(preflight=FLOOR_CHECK, floors=floors, trials=trial_counts)
            if history[-1] >= 18:
                counts = trials_by_profile[history[-1]]
                policies = G["SOLUTIONS"][:max(counts)]
                expected["sources"] = [sha(b"\n# BEGIN KAGIROI DELIVERY\n" + G["region"](*p)) for p in policies]
                expected["source_reuses"] = 1 + 2 * sum(counts) - len(policies)
            equal(record["native"]["standalone"], expected)
    equal(record["caches"], [[entries[p], calls[p] - entries[p]] for p in history])
    stats = [dict(profile=p, solved=0, total_ns=0, recovery_ns=0, wire_bytes=0,
                  by_round_ns=[0, 0], by_order_ns=[0, 0], by_task_ns=[0] * 6) for p in history]
    if native:
        for stat in stats:
            p = stat["profile"]
            stat.update(scan_ns=0, trial_compile_ns=0, bounded=2 * shortcuts if p >= 4 and (p-3) % 5 else 0)
            if p in avoided:
                stat["standalone_skipped"] = avoided[p]
                stat["boot_code_parts"] = 1 if p < 13 else 2
                if p >= 13:
                    stat["dictionary_skipped"] = dictionary_skips[p]
                if p >= 18:
                    stat["boot_code_parts"] = 3
                    stat["source_reuses"] = expected["source_reuses"]
    rows = record["rows"]
    require(type(rows) is list and len(rows) == 12 * len(stats), "incomplete repairs")
    for n in range(12):
        order = order_of(n, len(stats))
        for position, j in enumerate(order):
            row = rows[n * len(stats) + position]
            equal(row[:2], [n, j])
            elapsed, recovery = verify_solution(row[2:], program(history[j]), answers[n % 6])
            stat = stats[j]
            stat["solved"] += 1
            stat["total_ns"] += elapsed
            stat["recovery_ns"] += recovery
            stat["wire_bytes"] += row[3]
            stat["by_round_ns"][n // 6] += elapsed
            stat["by_order_ns"][int(order[0] != 0)] += elapsed
            stat["by_task_ns"][n % 6] += elapsed
            if native:
                stat["scan_ns"] += row[10]
                stat["trial_compile_ns"] += row[9]
    faster = [all(x > y for group in ("by_round_ns", "by_order_ns")
                  for x, y in zip(old[group], new[group])) for old, new in zip(stats, stats[1:])]
    return stats, faster


def verify_restarts(path, trial, source, read):
    """Check each boot, including the saved data and cleanup, against the trial."""
    def diagnostic(item):
        require(item["role"] == "diagnostic_fallback" and item["release_proof"] is False
                and item["direct_merge"] is False and item["acceptance_eligible"] is False, "invalid boot status")

    storage = read(path/"storage-persist-report.json", trial["storage_report_sha256"])
    diagnostic(storage)
    require(storage["verdict"]["status"] == "pass" and storage["run_id"] == trial["trial_run_id"]
            and storage["guest_built_kernel_sha256"] == trial["kernel_elf_sha256"]
            and storage["git_commit"] == source[0] and storage["on_image_readback"]
            and all(v["payload_digest_matches"] is True for v in storage["on_image_readback"]), "readback")
    phases = [p for p in storage["phases"] if p["guest_capture"]]
    equal([p["label"] for p in phases], ["boot1", "boot2"])
    equal([p["guest_capture"]["boot_identity"] for p in phases], trial["boot_identities"])
    for phase in phases:
        name = phase["label"]
        boot = phase["guest_capture"]["boot_identity"]
        require(type(boot) is str and re.fullmatch("[a-f0-9]{64}", boot),
                "repeated restart")
        item = read(path/name/"initial-export-capture.json")
        diagnostic(item)
        context = item["expected_context"]
        equal([context["git_commit"], context["source_generation"]], list(source))
        receipt = item["cleanup"]["embedded_receipt"]
        require(item["capture"]["binding"]["qemu_process_start_identity_digest"] == boot
                and context["kernel_sha256"] == trial["kernel_elf_sha256"]
                and context["operation"]["storage_run_id"] == trial["trial_run_id"]
                and context["operation"]["boot_phase"] == name and phase["run_ok"] is True
                and not item.get("capture_error") and not item.get("cleanup_error") and not item.get("qemu_error")
                and receipt["complete"] is True and receipt["qemu_child_terminal_observed"] is True,
                "unbound restart")


def verify_timeline(times, proposal, delivery, repairs, controls):
    # Timings are a guest measurement, never an approval. Independently
    # reconcile the inclusive phase costs with every timed inner operation.
    keys = ("prepare", "choose", "holdout", "controls", "apply")
    require(type(times) is dict and set(times) == {*keys, "total"}
            and all(type(n) is int and n > 0 for n in times.values())
            and times["total"] == sum(times[k] for k in keys)
            and times["choose"] >= sum(a+b for _, a, b in proposal[2])
            and times["holdout"] >= sum(r["total_ns"] for r in repairs)
            and times["controls"] >= sum(r["total_ns"] for r in controls)
            and times["apply"] >= delivery[5] + delivery[6], "invalid generation timing")


def verify(record, challenge, produced_tree, files):
    native = "native" in record
    require(set(record) - {"native"} == {"schema", "history", "challenge", "proposal", "active", "launcher",
                            "previous", "delivery", "inputs", "rows", "caches", "template",
                            "per_task_ns", "original_tree"}, "unexpected witness fields")
    legacy = record["schema"] == "kagiroi.self_host.updater.v1"
    require((legacy or (native and record["schema"] == NATIVE_SCHEMA))
            and re.fullmatch("[0-9a-f]{32}", challenge) and challenge == record["challenge"]
            and record["template"] == sha(TEMPLATE) and record["original_tree"] == tree(files),
            "unbound guest inputs")
    equal(record["per_task_ns"], BUDGET)
    history = record["history"]
    require(history in (NATIVE_HISTORIES if native else HISTORIES)
            and all(type(f) is int for f in history) and (not legacy or history[-1] < 18), "invalid ancestry")
    next_history = decide(history, record["proposal"], native, legacy=legacy)
    previous, proposed = launcher(history), launcher(next_history)
    active = program(history[-1])
    equal([record[k] for k in ("previous", "launcher", "active")],
          [sha(previous), sha(proposed), sha(active)])
    require(produced_tree == tree({**files, LAUNCHER: sha(proposed)}), "non-launcher edit")
    verify_solution(record["delivery"], active, answer(previous, proposed))
    pairs = repairs(challenge, record["proposal"][1], files)
    equal(record["inputs"], [[name, sha(old), sha(new)] for name, (old, new) in zip(PLAN["FILES"], pairs)])
    extra = {}
    floors = None
    if native:
        audit = record["native"]
        require(type(audit) is dict and set(audit) ==
                {"sha256", "preflight", "controls", "standalone", "timeline_ns"}
                and type(audit["sha256"]) is str and re.fullmatch("[a-f0-9]{64}", audit["sha256"])
                and audit["sha256"] != "0"*64 and audit["preflight"] == NATIVE_CHECK
                and type(audit["controls"]) is dict and set(audit["controls"]) == {"rows", "caches"},
                "invalid scanner witness")
        floors = [standalone_floor(target) for _, target in pairs]
        controls, _ = replay(audit["controls"], [3, 4, 5, 6, 7], pairs, True)
    stats, faster = replay(record, next_history, pairs, native, floors)
    if native:
        verify_timeline(audit["timeline_ns"], record["proposal"], record["delivery"], stats, controls)
        if not legacy:
            extra["journal_schema"] = NATIVE_SCHEMA
        extra["native"] = dict(sha256=audit["sha256"], preflight=NATIVE_CHECK, controls=controls,
                               standalone=audit["standalone"], timeline_ns=audit["timeline_ns"])
    return dict(challenge=challenge, history=history, successor=next_history,
                previous=sha(previous), launcher=sha(proposed), active=sha(active),
                candidate=record["proposal"][1], original_tree=record["original_tree"],
                generations=stats, faster=faster, caches=record["caches"], inputs=record["inputs"],
                ticket=PLAN["ticket"](next_history), release_proof=False, acceptance_eligible=False, **extra)


if __name__ == "__main__":
    raw = sys.stdin.buffer.read(65537)
    require(len(raw) <= 65536, "oversized updater record")
    data = json.loads(raw)
    report = verify(data["updater"], data["challenge"], data["tree"], source_manifest())
    print(json.dumps(report, separators=(",", ":"), allow_nan=False))
