#!/usr/bin/python3.11 -I
"""Resident entry point on the offline Kagiroi desktop. No host RPC."""
import os
import re
import sys
import time

ROOT = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, ROOT)

from journal import Journal
from lab_checks import verify
from lab_runtime import Child, Resident, encoded, fingerprint, require
from lab_session import drive, strict_loads, validate

HOME = "/home/.kagiroi/guest-lab"
NAMES = ("checker", "smol", "qwen")
CHUNK = 1800
MAX_RECORD = 2 * 1024 * 1024


def serve_checks():
    Child.send(1, b"READY")
    while True:
        raw = Child.receive(0, 192 * 1024, eof=True)
        if raw is None:
            return
        msg = strict_loads(raw)
        result = verify(msg["files"], msg["cases"])
        Child.send(1, encoded(dict(pid=os.getpid(), request=fingerprint(msg), verdict=result)))


def request(run, name, attempt, files, cases):
    return dict(run=run, job=name, attempt=attempt, files=files, cases=cases)


def receipt(path, tag, obj):
    data = encoded(obj)
    require(len(data) <= MAX_RECORD, "receipt limit")
    with open(path, "xb", buffering=0) as stream:
        log = Journal(stream, tag)
        for pos in range(0, len(data), CHUNK):
            log.add(data[pos:pos + CHUNK].hex())
        log.close()


def read_receipt(parts):
    require(0 < len(parts) <= 1 + MAX_RECORD // CHUNK
            and all(type(x) is str and len(x) == CHUNK * 2 for x in parts[:-1])
            and type(parts[-1]) is str and 0 < len(parts[-1]) <= CHUNK * 2, "invalid chunks")
    text = "".join(parts)
    raw = bytes.fromhex(text)
    obj = strict_loads(raw)
    require(len(raw) <= MAX_RECORD and encoded(obj).hex() == text, "bad encoding")
    return obj


def excerpt(text, width=73):
    return text.encode("ascii", "backslashreplace").decode().encode("unicode_escape").decode()[:width]


def display(kind, row, cases):
    if kind == "job":
        print("\n==", row["id"], " | ", row["total"], "checks  |  suite", row["suite"][:10])
    if kind == "edit":
        label = "SmolLM2  draft " if row["model"] == "smol" else "Qwen     repair"
        if row["problem"]:
            print("  failed ", excerpt(row["problem"].split("\n")[0]))
        print(label, "v" + str(row["attempt"]), row["file"], "/", row["function"])
        if row["accepted"]:
            lines = [s.strip() for s in row["code"].split("\n")[1:]
                     if s.strip() and not s.strip().startswith(("#", '"""'))]
            for line in lines[-3:]:
                print("         ", excerpt(line))
    if kind == "combine":
        print("COMBINE  v%d   functions from versions" % row["attempt"], *row["versions"])
    if kind == "rejected":
        print("REJECT   Invalid function. No write.")
    if kind == "check" and row.get("refusal"):
        print("REFUSED  ", row["refusal"], "| no cases run | suite", row["suite"][:10])
        time.sleep(1.4)
        return
    if kind == "check":
        failures = [r for r in row["results"] if not r["ok"]]
        n = len(row["results"])
        phase = "BASE" if row["attempt"] == 0 else ("FAIL" if failures else "PASS")
        print("%-8s %d/%d   suite %s   source %s" %
              (phase, n - len(failures), n, row["suite"][:10], row["source"][:10]))
        if failures:
            r = failures[0]
            case = cases[r["index"]]
            print("         ", excerpt("%s%s  expected %r  got %r" %
                                         (case["function"], tuple(case["args"]), case["expected"],
                                          r["actual"] if r["error"] == "mismatch" else r["error"])))
        time.sleep(1.4)


class Workshop:
    def __init__(self, run, directory, models):
        self.run, self.directory, self.models = run, directory, models
        self.budget = MAX_RECORD - 128 * 1024
        self.events = []
        self.cases = []

    def emit(self, kind, **row):
        event = dict(kind=kind, **row)
        self.budget -= len(encoded(event)) + 1
        require(self.budget >= 0, "record limit")
        self.events.append(event)
        display(kind, row, self.cases)

    def ask(self, model, *args):
        row = self.models[model].ask(*args)
        self.emit("inference", **row)
        return row["answer"]

    def check(self, name, attempt, files, cases):
        self.cases = cases
        child = self.models["checker"]
        req = request(self.run, name, attempt, files, cases)
        child.send(child.write, encoded(req))
        result = strict_loads(child.receive(child.read, 192 * 1024))
        require(result["pid"] == child.pid and result["request"] == fingerprint(req),
                "checker response mismatch")
        self.emit("checker", pid=child.pid, request=result["request"])
        return result["verdict"]

    def save(self, index, files):
        mark = fingerprint([self.run, index, files])
        receipt(self.directory + "/saved-" + str(index), mark, files)
        self.emit("checkpoint", index=index, tag=mark)
        print("SAVED    local snapshot", index + 1, " |  both models still resident")
        time.sleep(1.7)


def summary(run, plan, models):
    return dict(schema="kagiroi.guest_lab.v1", run=run, plan=fingerprint(plan),
                machine=os.uname().machine, supervisor=os.getpid(),
                pids={name: actor.pid for name, actor in models.items()})


def workshop(run, plan, models):
    directory = HOME + "/" + run
    os.makedirs(directory, exist_ok=False)
    info = summary(run, plan, models)
    team = Workshop(run, directory, models)
    print("KAGIROI   Offline workshop   /  ARM64   /  run", run[:12])
    print("SmolLM2  ", models["smol"].pid, " |  Qwen", models["qwen"].pid,
          " |  Checker", models["checker"].pid)
    result = drive(plan, team.ask, team.check, team.emit, team.save)
    print("\n" + ("PASS" if result["passed"] else "STOP"), "  ", result["completed"],
          "of", len(plan["queue"]), "jobs. No activation.")
    return dict(**info, events=team.events, result=result)


def console(run, plan, actors, stream):
    """Keep the models alive between requests. Only read owner-supplied local jobs."""
    accepted, current, outcomes = [], plan["files"], []
    standard = True
    while True:
        print("READY   run  |  next NAME  |  ask QUESTION  |  show FILE  |  quit", flush=True)
        line = stream.readline(512)
        if not line or line.strip() == "quit":
            break
        require(line.endswith("\n"), "command too long")
        verb, _, arg = line.strip().partition(" ")
        if verb == "ask" and 0 < len(arg.encode()) <= 320:
            for name in NAMES[1:]:
                answer = actors[name].ask("You are a helpful AI assistant.", arg, 96)
                print(name, actors[name].pid, excerpt(answer["answer"], 244))
            continue
        if verb == "show" and arg in current:
            for text in current[arg].split("\n"):
                print(excerpt(text, 200))
            continue
        if len(outcomes) == 8:
            print("STOP    Reached the session limit.")
            continue
        if verb == "run" and not arg and standard:
            proposed = plan
        elif verb == "next" and re.fullmatch(r"[a-z0-9_-]{1,36}", arg):
            try:
                with open(HOME + "/" + arg + ".json", "rb") as stream_job:
                    body = stream_job.read(32769)
                require(len(body) <= 32768, "large input")
                proposed = dict(files=current, queue=accepted + [strict_loads(body)])
                validate(proposed)
            except (ValueError, OSError, SyntaxError, RecursionError, OverflowError):
                print("REJECT  Invalid job. Check name, edit scope and examples.")
                continue
        else:
            print("REJECT  Unknown command or argument.")
            continue
        standard = False
        key = fingerprint([run, len(outcomes), proposed])
        report = workshop(key, proposed, actors)
        receipt(HOME + "/" + key + ".record", key, report)
        result = report["result"]
        outcomes.append(dict(run=key, passed=result["passed"], receipt=fingerprint(report)))
        accepted = proposed["queue"][:result["completed"]]
        current = result["files"]
    return dict(schema="kagiroi.guest_lab.console.v1", run=run, outcomes=outcomes,
                pids={key: actor.pid for key, actor in actors.items()},
                result=dict(files=current, passed=bool(outcomes) and all(o["passed"] for o in outcomes)))


def residents(root, run, plan, stream=None):
    actors = {}
    report = None
    exits = []
    try:
        for name in NAMES:
            peers = list(actors.values())
            actor = Child(serve_checks, peers) if name == "checker" else Resident(root, name, peers)
            actors[name] = actor
            actor.ready()
            print("READY    ", name, actor.pid)
        report = (workshop(run, plan, actors) if stream is None
                  else console(run, plan, actors, stream))
    finally:
        for actor in reversed(list(actors.values())):
            try:
                exits.append(actor.close())
            except (OSError, ValueError):
                print("ERROR   worker did not close normally")
        require(len(exits) == len(actors), "unconfirmed worker exit")
    report["exits"] = exits
    return report


def main():
    require(sys.argv[1:] in ([], ["serve"]), "try serve")
    with open(ROOT + "/queue.json", "rb") as stream:
        spec = strict_loads(stream.read(100 * 1024))
    run = spec["run"]
    require(re.fullmatch("[0-9a-f]{64}", run), "bad run")
    validate(spec["plan"])
    require(os.uname().machine == "aarch64", "requires aarch64")
    stream = None
    if sys.argv[1:]:
        stream = sys.stdin
        run = fingerprint([run, time.time_ns(), os.getpid()])
    print("KAGIROI   Loading two local language models and a separate test process")
    os.makedirs(HOME, exist_ok=True)
    try:
        result = residents(ROOT + "/models", run, spec["plan"], stream)
        receipt(HOME + "/" + run + ".done", run, result)
    except Exception as exc:
        last = exc.__traceback__
        while last.tb_next:
            last = last.tb_next
        print("ERROR   ", type(exc).__name__, last.tb_frame.f_code.co_name, last.tb_lineno)
        receipt(HOME + "/" + run + ".failed", run, dict(error=type(exc).__name__))
        raise
    print("CLOSED   Models and checker stopped. Record saved in Kagiroi home.")
    return 0 if result["result"]["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
