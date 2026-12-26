"""Exercise the fixed live-swap supervisor and its counter inside an S3 guest.

Only probe() is a guest entry. The caller supplies the installed fixture
directory, never a package path from a build request. The owner of the S3
operation must still bind these observations to the build and its journal.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import time

SERVICE = Path("/usr/bin/kagiroi-service")
COUNTER = "live-swap-counter"
OWNER = "kagiroi-live-swap"
GOOD, BAD = "0.2.0", "0.3.0"
LIMIT = 65536

# The original counter owns computation and validates each ACK. This adapter
# records both sides of its actual pipe. Pausing after ACKs 2 and 4 fixes the
# two cut points without depending on Python startup or on the guest clock.
MONITOR = r"""
import json
import os
import runpy
import sys
import time

root = os.environ["KAGIROI_LIVE_SWAP_ROOT"]
counter = runpy.run_path(os.path.join(os.path.dirname(__file__), "counter.py"))

def observe(frame):
    with open(os.path.join(root, "counter.jsonl"), "a") as out:
        print(json.dumps([os.getpid(), frame], separators=(",", ":")), file=out)

class In:
    def readline(self, size):
        line = sys.stdin.readline(size)
        frame = json.loads(line)
        observe(frame)
        if frame["op"] == "ack":
            step = frame["step"]
            if step in (2, 4):
                deadline = time.monotonic() + 15
                while not os.path.isfile(os.path.join(root, "continue-" + str(step))):
                    if time.monotonic() >= deadline:
                        raise TimeoutError("counter did not resume")
                    time.sleep(0.01)
            if step == 6:
                if sys.stdin.readline(size):
                    raise ValueError("unexpected acknowledgement")
                observe({"op":"eof"})
                raise SystemExit(0)
        return line

class Out:
    pending = ""
    def write(self, text):
        self.pending += text
        return len(text)
    def flush(self):
        frame = json.loads(self.pending)
        sys.stdout.write(self.pending)
        sys.stdout.flush()
        observe(frame)
        self.pending = ""

counter["serve"](In(), Out(), sys.stderr)
"""


def require(condition, reason):
    if not condition:
        raise ValueError("swap trial: " + reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def same(left, right):
    # A boolean is not a generation or a checkpoint number.
    def canonical(value):
        return json.dumps(value, sort_keys=True, allow_nan=False, separators=(",", ":"))
    require(canonical(left) == canonical(right), "mismatched observation")


def packages(directory, root):
    bundle = runpy.run_path(str(directory/"bundle.py"))
    source = directory/"swapd.py"
    sample = directory/"packages/counter-1.0.0"
    counter = root/"counter"
    (counter/"bin").mkdir(parents=True)
    manifest = (sample/"kagiroi-package.toml").read_text(encoding="utf-8")
    require(manifest.count('path = "bin/counter.py"') == 1, "unknown counter entry")
    (counter/"kagiroi-package.toml").write_text(
        manifest.replace('path = "bin/counter.py"', 'path = "bin/observe.py"'), encoding="utf-8")
    (counter/"bin/observe.py").write_bytes(MONITOR.encode())
    worker = (sample/"bin/counter.py").read_bytes()
    (counter/"bin/counter.py").write_bytes(worker)
    good = bundle["supervisor_package"](root, GOOD, swapd=source)
    broken = bundle["supervisor_package"](root, BAD, broken=True, swapd=source)
    # Give only the successor a new operation summary. Its next status must
    # include work committed by the old supervisor, including after rollback.
    successor = good/"bin"/OWNER
    code = successor.read_text()
    marker = 'return {"schema": STATUS_SCHEMA,'
    require(code.count(marker) == 1, "ambiguous status implementation")
    successor.write_text(code.replace(marker, marker+' "committed_steps": sum(s["step"] for s in services),'))
    hashes = dict(swapd=digest(source.read_bytes()), bundle=digest((directory/"bundle.py").read_bytes()),
                  counter=digest(worker), monitor=digest(MONITOR.encode()),
                  successor=digest((good/"bin"/OWNER).read_bytes()), broken=digest((broken/"bin"/OWNER).read_bytes()))
    store = root/"preload"
    store.mkdir()
    for i, (key, package) in enumerate((("counter", counter), ("successor", good), ("broken", broken))):
        raw, sha = bundle["bundle"](package)
        (store/f"{i}.json").write_bytes(raw)
        hashes[key+"_package"] = sha
    return hashes


def complete_lines(path, *, partial=False):
    try:
        with path.open("rb") as stream:
            raw = stream.read(LIMIT + 1)
    except FileNotFoundError:
        if partial:
            return []
        raise
    require(len(raw) <= LIMIT and (partial or raw.endswith(b"\n")), "incomplete or oversized journal")
    return raw.split(b"\n")[:-1]


def wait(child, ready, phase):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if ready():
            return
        require(child.poll() is None, "early exit " + phase)
        time.sleep(0.01)
    raise TimeoutError("swap trial: " + phase)


def replies(path, partial=False):
    return [json.loads(line) for line in complete_lines(path, partial=partial) if line.startswith(b"{")]


def installed(root, hashes):
    store = root/"store"
    for key, path in (("counter", store/COUNTER/"1.0.0/bin/counter.py"),
                      ("monitor", store/COUNTER/"1.0.0/bin/observe.py"),
                      ("successor", store/OWNER/GOOD/"bin"/OWNER),
                      ("broken", store/OWNER/BAD/"bin"/OWNER)):
        same(digest(path.read_bytes()), hashes[key])


def transfer(root):
    data, checksum = complete_lines(root/"supervisor-state.json", partial=False)
    same(digest(data), checksum.decode("ascii"))
    state = json.loads(data)
    same(state["schema"], "kagiroi.live_swap.supervisor_state.v1")
    service, = state["services"]
    same(service["name"], COUNTER)
    same(service["worker"]["version"], "1.0.0")
    same(service["worker"]["pending_b64"], "")
    same(service["restarts"], 0)
    same(state["set_aside"], [])
    same(state["pending_lines"], [])
    same(state["partial_b64"], "")
    same(state["store_asked"], [])
    # Only this trial's fixed counter, private paths and three local fixture
    # manifests are present. Preserve the exact bytes for independent review.
    return dict(state_sha256=digest(data), state_wire=data.decode("utf-8"),
                written_by=state["written_by"], accept_id=state["accept_id"],
                seq=state["seq"], session=state["session"], successor=state["successor"]["version"],
                pump_pid=state["pump"]["pid"], worker_pid=service["worker"]["pid"],
                worker_generation=service["worker"]["generation"], job=service["job"])


def request_ids(challenge):
    return [f"{challenge}-{i}" for i in range(1, 10)]


def work(challenge):
    return dict(challenge=challenge, period=0.01, show_every=1000)


def drive(child, root, challenge, hashes):
    ids = iter(request_ids(challenge))
    expected = 0

    def request(op, *, accepted=True, **params):
        nonlocal expected
        rid = next(ids)
        data = (json.dumps(dict(id=rid, op=op, **params))+"\n").encode()
        require(child.stdin.write(data) == len(data), "short command")
        expected += 1
        wait(child, lambda: len(replies(root/"out", True)) >= expected, op)
        seen = replies(root/"out", True)
        require(len(seen) == expected and seen[-1]["id"] == rid and seen[-1]["ok"] is accepted,
                "unexpected command result")
        return seen[-1]

    def status(step):
        wait(child, lambda: len(complete_lines(root/"counter.jsonl", partial=True)) >= 1+2*step,
             f"ack {step}")
        request("status")

    request("start", service=COUNTER, version="1.0.0", input=work(challenge))
    installed(root, hashes)
    status(2)
    request("swap-supervisor", version=GOOD)
    first = transfer(root)
    (root/"continue-2").write_bytes(b"1")
    status(4)
    # Damage only the private copy. The running successor must detect the
    # change using the bundle it inherited, before writing any new state.
    entry = root/"store"/OWNER/BAD/"bin"/OWNER
    original = entry.read_bytes()
    same(digest(original), hashes["broken"])
    entry.write_bytes(original[:-1])
    damaged = digest(entry.read_bytes())
    refusal = request("swap-supervisor", version=BAD, accepted=False)
    same(refusal["code"], "LIVE_SWAP_ENTRY_CHANGED")
    status(4)
    same(transfer(root), first)
    entry.write_bytes(original)
    installed(root, hashes)
    request("swap-supervisor", version=BAD)
    wait(child, lambda: len(complete_lines(root/"swap-record.jsonl", partial=True)) >= 9, "rollback")
    second = transfer(root)
    (root/"continue-4").write_bytes(b"1")
    status(6)
    # quit terminates the supervisor. The final response is checked after wait.
    last = (json.dumps(dict(id=next(ids), op="quit"))+"\n").encode()
    require(child.stdin.write(last) == len(last), "short quit")
    child.stdin.close()
    return [first, second], dict(damaged_sha256=damaged, retained_sha256=first["state_sha256"])


def check(result):
    for name, count in (("transfers", 2), ("replies", 9), ("records", 9), ("acknowledgements", 14)):
        require(type(result.get(name)) is list and len(result[name]) == count, "wrong number of " + name)
    same([result[k] for k in ("schema", "role", "acceptance_eligible", "release_proof", "direct_merge", "exit_code")],
         ["kagiroi.self_host.swap.v2", "diagnostic_fallback", False, False, False, 0])
    require(type(result["elapsed_ns"]) is int and result["elapsed_ns"] > 0, "invalid duration")
    require(re.fullmatch("[0-9a-f]{32}", result["challenge"]), "invalid challenge")
    hashes = result["hashes"]
    require(set(hashes) == {"swapd", "bundle", "counter", "monitor", "successor", "broken",
                            "counter_package", "successor_package", "broken_package"}
            and all(re.fullmatch("[0-9a-f]{64}", h) for h in hashes.values())
            and len(set(hashes.values())) == len(hashes), "missing or repeated artifact")
    session, pid, worker, pump = (result[k] for k in ("session", "supervisor_pid", "worker_pid", "pump_pid"))
    pids = [result["driver_pid"], pid, worker, pump]
    require(all(type(p) is int and p > 0 for p in pids) and len(set(pids)) == 4, "invalid process identity")
    require(re.fullmatch("[a-f0-9]{8}", session), "invalid supervisor session")
    challenge = result["challenge"]
    ids = request_ids(challenge)
    commands = ["start", "status"] + ["swap-supervisor", "status"] * 3 + ["quit"]
    for i, (reply, op, rid) in enumerate(zip(result["replies"], commands, ids, strict=True)):
        if i == 4:
            same([reply[k] for k in ("schema","id","op","ok","code")],
                 ["kagiroi.live_swap.reply.v1", rid, op, False, "LIVE_SWAP_ENTRY_CHANGED"])
            require("result" not in reply, "refusal with result")
            continue
        same({k: v for k, v in reply.items() if k != "result"},
             dict(schema="kagiroi.live_swap.reply.v1", id=rid, op=op, ok=True))
    responses = [r.get("result") for r in result["replies"]]
    same(responses[0], dict(accepted=True, service=COUNTER, version="1.0.0"))
    same(responses[-1], dict(accepted=True))
    for i, version in ((2, GOOD), (6, BAD)):
        same(responses[i], dict(accepted=True, to=version, watch=dict(op="status")))
    for i, (version, step, seq) in enumerate((("0.1.0", 2, 4), (GOOD, 4, 6), (GOOD, 4, 7), (GOOD, 6, 9))):
        status = responses[1+2*i]
        same([status[k] for k in ("schema", "pid", "supervisor", "session", "last_seq", "set_aside")],
             ["kagiroi.live_swap.status.v1", pid, version, session, seq, []])
        same(status["installed"], [f"{OWNER} {GOOD}", f"{OWNER} {BAD}", f"{COUNTER} 1.0.0"])
        same(status.get("committed_steps"), step if version == GOOD else None)
        checkpoint = dict(count=step, by="1.0.0")
        same(status["services"], [dict(service=COUNTER, current="1.0.0", pid=worker, stable="1.0.0",
             previous=None, generation=1, step=step, checkpoint=checkpoint, effect_open=False, stopped=None,
             trial=None, pending=None, host_pid=None, versions=["1.0.0"])])
        if i in (0, 2):
            row = result["transfers"][i//2]
            require(re.fullmatch("[0-9a-f]{64}", row["state_sha256"]), "invalid state digest")
            same(row, dict(state_sha256=digest(row["state_wire"].encode()), state_wire=row["state_wire"],
                 written_by=version, accept_id=ids[2+2*i],
                 seq=seq+1, session=session, successor=(GOOD, BAD)[i//2], pump_pid=pump, worker_pid=worker,
                 worker_generation=1, job=dict(work=work(challenge), step=step, checkpoint=checkpoint,
                                              effect_open=False, result=None, finished=False)))
    require(result["transfers"][0]["state_sha256"] != result["transfers"][1]["state_sha256"],
            "missing or repeated transfer")
    same(result["preflight"]["retained_sha256"], result["transfers"][0]["state_sha256"])
    require(re.fullmatch("[0-9a-f]{64}", result["preflight"]["damaged_sha256"])
            and result["preflight"]["damaged_sha256"] not in hashes.values(), "unchanged candidate")
    transitions = [
        ("installed", None, "1.0.0", "preloaded"), ("installed", None, GOOD, "preloaded"),
        ("installed", None, BAD, "preloaded"), ("started", None, "1.0.0", "first_start"),
        ("supervisor_swapping", "0.1.0", GOOD, None), ("supervisor_applied", "0.1.0", GOOD, None),
        ("refused", None, None, "監督の実行ファイルを照合できません"),
        ("supervisor_swapping", GOOD, BAD, None), ("supervisor_rolled_back", BAD, GOOD, "successor_failed:RuntimeError")]
    for i, (row, transition) in enumerate(zip(result["records"], transitions, strict=True), 1):
        same([row[k] for k in ("schema", "seq", "session", "supervisor", "role", "acceptance_eligible", "release_proof")],
             ["kagiroi.live_swap.record.v1", i, session, "0.1.0" if i <= 5 else GOOD,
              "diagnostic_fallback", False, False])
        same([row[k] for k in ("event", "from", "to", "reason")], list(transition))
        if i <= 3:
            same(row["service"], COUNTER if i == 1 else OWNER)
            package = ("counter", "successor", "broken")[i-1]
            same(row["package"], dict(name=COUNTER if i == 1 else OWNER, version=transition[2],
                                      sha256=result["hashes"][package+"_package"]))
        elif i == 4:
            same([row["service"], row["generation"], row["step"]], [COUNTER, 1, 0])
        elif i == 7:
            same([row["request"], row["code"], row["service"], row["generation"], row["step"]],
                 ["swap-supervisor", "LIVE_SWAP_ENTRY_CHANGED", None, None, None])
        else:
            same([row[k] for k in ("service", "step", "generation", "workers")],
                 [None, None, None, {COUNTER: worker}])
            if i == 6:
                healthy = row["timings_ms"]["exec_to_healthy"]
                require(type(healthy) is int and 0 <= healthy <= 10000, "invalid successor duration")
    same(result["acknowledgements"], [[worker, frame] for frame in expected_frames(challenge)])
    check_comparison(result["comparison"], challenge, hashes)
    for earlier in result["comparison"]:
        require(earlier["session"] != session and not set(pids).intersection((earlier["pid"], earlier["worker_pid"])),
                "reused comparison process")


def expected_frames(challenge):
    base = dict(protocol="kagiroi.service.v1", job=COUNTER, generation=1)
    frames = [dict(base, step=0, op="resume", checkpoint=None, input=work(challenge))]
    for step in range(1, 7):
        frames.extend([dict(base, step=step-1, op="checkpoint", state=dict(count=step, by="1.0.0")),
                       dict(base, step=step, op="ack")])
    frames.append({"op": "eof"})
    return frames


def execute(program, root, preload, drive_job):
    env = dict(LC_ALL="C.UTF-8", KAGIROI_LIVE_SWAP_ROOT=str(root),
               KAGIROI_LIVE_SWAP_PRELOAD=str(preload), KAGIROI_SERVICE_SUPERVISOR=str(SERVICE))
    with (root/"out").open("xb") as output, (root/"err").open("xb") as err:
        child = subprocess.Popen([sys.executable, "-I", "-S", "-B", str(program)],
                                 stdin=subprocess.PIPE, stdout=output, stderr=err, env=env, bufsize=0)
        try:
            result = drive_job(child)
            require(child.wait(timeout=25) == 0, "supervisor failed")
        finally:
            if not child.stdin.closed:
                try:
                    child.stdin.write(b"quit\n")
                except BrokenPipeError:
                    pass
                child.stdin.close()
            if child.poll() is None:
                try:
                    child.wait(timeout=25)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)
    return result, child.pid


def compare(directory, root, challenge, hashes):
    # Only fixed, locally built programs are compared. Each gets its own
    # disposable counter. No descriptor, state or output of the live job
    # exists until the two transcripts agree.
    observations = []
    programs = [(directory/"swapd.py", "swapd", "0.1.0"),
                (root/("supervisor-"+GOOD)/"bin"/OWNER, "successor", GOOD)]
    for program, key, version in programs:
        folder = root/("compare-"+key)
        folder.mkdir(mode=0o700)
        for step in (2, 4):
            (folder/f"continue-{step}").write_bytes(b"1")
        preload = folder/"preload"
        preload.mkdir()
        (preload/"counter.json").write_bytes((root/"preload/0.json").read_bytes())
        same(digest(program.read_bytes()), hashes[key])

        def exercise(child):
            def feed(op, **params):
                message = (json.dumps(dict(id=challenge+"-"+op, op=op, **params))+"\n").encode()
                require(child.stdin.write(message) == len(message), "short comparison command")
            feed("start", service=COUNTER, version="1.0.0", input=work(challenge))
            wait(child, lambda: len(complete_lines(folder/"counter.jsonl", partial=True)) >= 13, "comparison")
            feed("status")
            wait(child, lambda: len(replies(folder/"out", True)) >= 2, "comparison status")
            feed("quit")
            child.stdin.close()

        _, pid = execute(program, folder, preload, exercise)
        replies_seen = replies(folder/"out")
        frames = [json.loads(raw) for raw in complete_lines(folder/"counter.jsonl")]
        status = replies_seen[1]["result"]
        observations.append(dict(pid=pid, version=version, program_sha256=hashes[key], session=status["session"],
                                 worker_pid=frames[0][0], replies=replies_seen, acknowledgements=frames))
    check_comparison(observations, challenge, hashes)
    return observations


def check_comparison(observations, challenge, hashes):
    require(len(observations) == 2, "incomplete comparison")
    identities, sessions = set(), set()
    for observation, (version, key) in zip(observations, (("0.1.0","swapd"), (GOOD,"successor")), strict=True):
        worker, pid = observation["worker_pid"], observation["pid"]
        session = observation["session"]
        require(all(type(p) is int and p > 0 for p in (worker,pid)), "comparison identity")
        identities.update((worker,pid))
        sessions.add(session)
        same([observation["program_sha256"], observation["version"]], [hashes[key], version])
        for reply, op in zip(observation["replies"], ("start","status","quit"), strict=True):
            same({k:v for k,v in reply.items() if k!="result"},
                 dict(schema="kagiroi.live_swap.reply.v1", id=challenge+"-"+op, op=op, ok=True))
        start, status, quit_result = (r["result"] for r in observation["replies"])
        same(start, dict(accepted=True, service=COUNTER, version="1.0.0"))
        same(quit_result, dict(accepted=True))
        same([status[k] for k in ("pid","session","supervisor","installed","last_seq","set_aside")],
             [pid, session, version, [COUNTER+" 1.0.0"], 2, []])
        same(status.get("committed_steps"), 6 if version == GOOD else None)
        service, = status["services"]
        same([service[k] for k in ("pid","step","checkpoint","effect_open","generation","stopped")],
             [worker,6,dict(count=6, by="1.0.0"),False,1,None])
        same(observation["acknowledgements"], [[worker, frame] for frame in expected_frames(challenge)])
    require(len(identities)==4 and len(sessions)==2, "reused comparison")


def probe(directory: Path, challenge: str) -> dict:
    require(directory.is_absolute() and re.fullmatch("[0-9a-f]{32}", challenge), "invalid input")
    start = time.monotonic_ns()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="s3-swap-") as tmp:
        root = Path(tmp)
        hashes = packages(directory, root)
        comparison = compare(directory, root, challenge, hashes)
        (states, preflight), pid = execute(directory/"swapd.py", root, root/"preload",
                                           lambda child: drive(child, root, challenge, hashes))
        response = replies(root/"out")
        report = dict(schema="kagiroi.self_host.swap.v2", challenge=challenge, driver_pid=os.getpid(),
                      preflight=preflight, comparison=comparison,
                      supervisor_pid=pid, worker_pid=states[0]["worker_pid"], pump_pid=states[0]["pump_pid"],
                      session=states[0]["session"], hashes=hashes, transfers=states, replies=response,
                      records=[json.loads(r) for r in complete_lines(root/"swap-record.jsonl")],
                      acknowledgements=[json.loads(r) for r in complete_lines(root/"counter.jsonl")],
                      exit_code=0, elapsed_ns=time.monotonic_ns()-start, role="diagnostic_fallback",
                      acceptance_eligible=False, release_proof=False, direct_merge=False)
        check(report)
        require(len(json.dumps(report).encode()) < LIMIT, "oversized proof")
        return report
