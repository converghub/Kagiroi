"""Prepare, record and replay a self-contained two-model Kagiroi desktop trial."""

import argparse
import difflib
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RESOLVER = ROOT / "apps/abi_resolver"
sys.path[:0] = [str(HERE), str(RESOLVER), str(ROOT / "scripts")]

import bundle
import journal
import lab_checks
import lab_guest as guest
import lab_pack
from lab_codec import Codec
from lab_runtime import encoded, fingerprint, require
from lab_session import drive, strict_loads, validate

COMMAND = "run python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py"
SOURCES = {"guest.py": HERE / "lab_guest.py", "journal.py": RESOLVER / "journal.py",
           "probe.py": RESOLVER / "probe.py",
           **{name: HERE / name for name in
              ("lab_checks.py", "lab_session.py", "lab_codec.py", "lab_runtime.py")}}


def equal(actual, expected):
    require(encoded(actual) == encoded(expected), "lab record mismatch")


def script():
    return {"version": 1, "steps": [
        {"op": "wait", "ms": 12000}, *bundle.typed(COMMAND),
        {"op": "wait", "ms": 1500}]}


class Replay:
    """Reconstruct prompts, permitted edits, checks and checkpoints in order.

    Decoding verifies the record against the staged tokenizer. It does not
    independently attest the processor, weights, or source of the token IDs.
    """
    def __init__(self, run, pids, events, codecs, read):
        self.run, self.pids = run, pids
        self.codecs, self.read = codecs, read
        self.events, self.cursor = events, 0
        self.checks = []

    def emit(self, kind, **row):
        require(self.cursor < len(self.events), "truncated lab record")
        equal(self.events[self.cursor], dict(kind=kind, **row))
        self.cursor += 1
        if kind == "check":
            self.checks.append(dict(id=row["id"], attempt=row["attempt"],
                                    suite=row["suite"], source=row["source"],
                                    passed=row["passed"], total=len(row["results"]),
                                    executed=0 if row.get("refusal") else len(row["results"]),
                                    refusal=row.get("refusal"),
                                    ok=sum(r["ok"] for r in row["results"])))

    def ask(self, model, system, question, limit, prefix):
        require(self.cursor < len(self.events), "missing inference")
        codec = self.codecs[model]
        ids = codec.chat(system, question) + (codec.encode(prefix) if prefix else [])
        tokens = self.events[self.cursor]["generated"]
        require(type(tokens) is list and len(tokens) <= limit <= 384
                and len(ids) + limit <= 1024, "bad token count")
        answer = codec.decode(tokens)
        self.emit("inference", model=model, pid=self.pids[model], input=fingerprint(ids),
                  tokens=len(ids), generated=tokens, answer=answer, limit=limit)
        return answer

    def check(self, job, attempt, files, cases):
        req = guest.request(self.run, job, attempt, files, cases)
        self.emit("checker", pid=self.pids["checker"], request=fingerprint(req))
        return lab_checks.verify(files, cases)

    def save(self, index, files):
        mark = fingerprint([self.run, index, files])
        equal(self.read(mark), files)
        self.emit("checkpoint", index=index, tag=mark)


def replay(spec, report, codecs, read):
    run, plan = spec["run"], spec["plan"]
    pids, events = report["pids"], report["events"]
    require(type(pids) is dict and set(pids) == set(guest.NAMES) and type(events) is list,
            "incomplete crew")
    ids = [report["supervisor"], *pids.values()]
    require(all(type(x) is int and x > 0 for x in ids) and len(set(ids)) == 4, "invalid PID")
    audit = Replay(run, pids, events, codecs, read)
    result = drive(plan, audit.ask, audit.check, audit.emit, audit.save)
    require(audit.cursor == len(events), "trailing events")
    expected = dict(schema="kagiroi.guest_lab.v1", run=run, plan=fingerprint(plan),
                    machine="aarch64", supervisor=ids[0], pids=pids, events=events,
                    exits=[pids[k] for k in reversed(guest.NAMES)], result=result)
    equal(report, expected)
    return audit.checks


def collaboration(events):
    """Count only executed, failed drafts followed by a different model's passing edit."""
    jobs = []
    for event in events:
        kind = event["kind"]
        if kind == "job":
            jobs.append(dict(id=event["id"], suite=event["suite"], authors=[], failed_draft=False,
                             repaired=False, correct_at_start=False))
            authors = {}
        elif kind == "edit" and event["accepted"]:
            model = event["model"]
            authors[event["attempt"]] = model
            if model not in jobs[-1]["authors"]:
                jobs[-1]["authors"].append(model)
        elif kind == "combine":
            authors[event["attempt"]] = "combined"
        elif kind == "check":
            require(event["suite"] == jobs[-1]["suite"], "suite changed within job")
            version = event["attempt"]
            if not version:
                jobs[-1]["correct_at_start"] = event["passed"]
            elif version == 1:
                jobs[-1]["failed_draft"] = (authors.get(version) == "smol"
                                             and not event["passed"] and not event.get("refusal"))
            elif (jobs[-1]["failed_draft"] and event["passed"]
                  and authors.get(version) in ("qwen", "combined")):
                jobs[-1]["repaired"] = True
    return jobs


def changes(before, after):
    lines = []
    for key in sorted(before):
        for line in difflib.unified_diff(before[key].splitlines(True), after[key].splitlines(True),
                                         "a/" + key, "b/" + key):
            lines.append(line if line.endswith("\n") else line + "\n\\ No newline at end of file\n")
    return "".join(lines)


def verify(work):
    from evolution import image
    import kagiroi_update as update

    require(not update.in_use(work / "disk.img"), "guest disk still active")
    spec = image.read_json(work / "spec.json")
    require(set(spec) == {"plan", "run"} and re.fullmatch("[0-9a-f]{64}", spec["run"]), "bad run")
    validate(spec["plan"])
    payload = work / "payload"
    require({p.name for p in payload.iterdir()} == {"models", "queue.json", *SOURCES},
            "wrong package inventory")
    equal(image.read_json(work / "input.json"), script())
    require((payload / "queue.json").read_bytes() == encoded(spec), "queue changed")
    for name, source in SOURCES.items():
        require(image.file_sha(payload / name) == image.file_sha(source), "source changed")
    lab_pack.validate(payload / "models")
    witness = image.witness(work)
    equal(witness, image.read_json(work / "before.json"))
    home = image.read_home(work)

    def read(tag):
        return guest.read_receipt(journal.recover(home, tag))

    report = read(spec["run"])
    codecs = {m: Codec(str(payload / "models" / (m + ".bpe"))) for m in lab_pack.MODELS}
    checks = replay(spec, report, codecs, read)
    result = report["result"]
    diff = changes(spec["plan"]["files"], result["files"])
    session = dict(schema="kagiroi.guest_lab.replay.v1", run=spec["run"], input=report["plan"],
                   image=witness, pids=report["pids"], checks=checks, receipt=fingerprint(report),
                   collaboration=collaboration(report["events"]),
                   passed=result["passed"], completed=result["completed"], **image.DIAGNOSTIC)
    return report, session, diff


def prepare(work, models, path):
    from evolution import image
    work = Path(os.path.abspath(work))
    require(ROOT / "out/review" in work.parents and work.resolve() == work
            and not os.path.lexists(work), "use a fresh path in out/review")
    require((ROOT / "out/broker/bin/kagiroi-broker").is_file(), "install the checkout broker")
    mode = image.read_json(ROOT / ".git/kagiroi/host-admission.json")["mode"]
    require(mode == "shared", "shared slot required")
    image.regular(path)
    require(path.stat().st_size <= 128 * 1024, "plan too large")
    plan = strict_loads(path.read_bytes())
    validate(plan)
    spec = dict(run=secrets.token_hex(32), plan=plan)
    expected = lab_pack.validate(models)
    work.mkdir(parents=True, mode=0o700)
    payload = work / "payload"
    payload.mkdir()
    for name, source in SOURCES.items():
        shutil.copyfile(source, payload / name)
    (payload / "guest.py").chmod(0o700)
    (payload / "queue.json").write_bytes(encoded(spec))
    for key, digest in expected.items():
        dest = payload / "models" / key
        dest.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(models / key, dest)
        require(image.file_sha(dest) == digest, "staging mismatch")
    (payload / "models/lab-infer").chmod(0o700)
    image.write_json(work / "spec.json", spec)
    image.write_json(work / "input.json", script())
    bundle.disk(work, payload, None)
    image.write_json(work / "before.json", image.witness(work))
    return work, spec


def wait_for_receipt(work, run, completed):
    """Only poll the disk. No prompts, patches or verdicts cross into the guest."""
    from evolution import image
    for _ in range(1200):
        try:
            parts = journal.recover(image.read_home(work), run)
        except ValueError:
            yield None
            continue
        report = guest.read_receipt(parts)
        completed.append(fingerprint(report))
        yield None
        yield None
        return
    raise ValueError("incomplete guest session")


def run(work, models, plan):
    import kagiroi_dawn_record as dawn
    from evolution import image
    work, spec = prepare(work, models, plan)
    completed = []
    print("Prepared offline trial", spec["run"], flush=True)
    code = dawn.main(["record", "--headless", "--renderer", "cpu", "--shared-guest-slot",
                      "--res", "1280x720", "--scale", "1", "--desktop-disk", str(work / "disk.img"),
                      "--script", str(work / "input.json"), "--out", str(work / "record"),
                      "--fps", "1", "--timeout-secs", "1650"],
                     offline_feedback=wait_for_receipt(work, spec["run"], completed))
    require(code == 0 and len(completed) == 1, "incomplete recording")
    report, session, diff = verify(work)
    equal(completed, [session["receipt"]])
    image.write_json(work / "events.json", report)
    image.write_json(work / "session.json", session)
    with (work / "changes.diff").open("xb") as out:
        out.write(diff.encode())
    return session


def main():
    parser = argparse.ArgumentParser(description="Kagiroi のオフライン常駐実験")
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("prepare")
    build.add_argument("--smol", type=Path, required=True)
    build.add_argument("--qwen", type=Path, required=True)
    build.add_argument("--models", type=Path, required=True)
    record = commands.add_parser("run")
    record.add_argument("--models", type=Path, required=True)
    record.add_argument("--plan", type=Path, required=True)
    record.add_argument("--out", type=Path, required=True)
    audit = commands.add_parser("verify")
    audit.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    for signum in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(signum, signal.default_int_handler)
    require(sys.version_info >= (3, 11), "use Python 3.11 or newer")
    if args.command == "prepare":
        lab_pack.prepare(args.smol, args.qwen, args.models)
        print("Verified", len(lab_pack.validate(args.models)), "pack files")
        return 0
    if args.command == "run":
        require(Path.cwd().resolve() == ROOT, "run from checkout root")
        session = run(args.out, args.models, args.plan)
    else:
        report, session, diff = verify(args.out)
        equal(report, strict_loads((args.out / "events.json").read_bytes()))
        equal(session, strict_loads((args.out / "session.json").read_bytes()))
        require((args.out / "changes.diff").read_bytes() == diff.encode(), "different diff")
    print(encoded(session).decode())
    return 0 if session["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
