"""Reconstruct a bounded supervisor handoff from the signed-inventory sources.

This verifier runs on the host. It never executes a guest script, launches a
service or opens a location supplied by the record. The enclosing Rust reader
checks the Task and the sealed journal, including the guest driver's identity.
"""
import ast
import hashlib
import json
from pathlib import Path
import re
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[3]
SERVICE = ROOT/"apps/live_swap"
WORKER = "live-swap-counter"
SUPERVISOR = "kagiroi-live-swap"
FLAGS = dict(role="diagnostic_fallback", acceptance_eligible=False, release_proof=False, direct_merge=False)


def require(value, reason):
    if not value:
        raise ValueError(reason)


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def check(actual, expected):
    require(encode(actual) == encode(expected), "supervisor record mismatch")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def literal(file, name):
    values = [node.value for node in ast.parse(file.read_bytes()).body if isinstance(node, ast.Assign)
              and len(node.targets) == 1 and getattr(node.targets[0], "id", None) == name]
    require(len(values) == 1 and isinstance(values[0], ast.Constant) and type(values[0].value) is str,
            "ambiguous local fixture")
    return values[0].value


def package(manifest, files):
    members = {k:dict(text=v, sha256=sha(v.encode())) for k,v in files.items()}
    return sha(encode(dict(schema="kagiroi.live_swap.package_bundle.v1", manifest_text=manifest,
                           manifest=tomllib.loads(manifest), files=members)))


def fixtures():
    base = SERVICE/"packages/counter-1.0.0"
    manifest = (base/"kagiroi-package.toml").read_text().replace('path = "bin/counter.py"', 'path = "bin/observe.py"')
    worker = (base/"bin/counter.py").read_text()
    monitor = literal(Path(__file__).with_name("s3_swap.py"), "MONITOR")
    source = (SERVICE/"swapd.py").read_text()
    seed = 'SUPERVISOR_VERSION = "0.1.0"'
    require(source.count(seed) == 1, "unexpected supervisor version")
    hashes = dict(swapd=sha(source.encode()), bundle=sha((SERVICE/"bundle.py").read_bytes()),
                  counter=sha(worker.encode()), monitor=sha(monitor.encode()),
                  counter_package=package(manifest, {"bin/observe.py": monitor, "bin/counter.py": worker}))
    for kind, version in (("successor","0.2.0"), ("broken","0.3.0")):
        body = source.replace(seed, f'SUPERVISOR_VERSION = "{version}"')
        if kind == "broken":
            marker = "    state = load_state(state_path)\n    swapd = Swapd.from_state(state)\n"
            require(body.count(marker) == 1, "unexpected supervisor resume")
            body = body.replace(marker, literal(SERVICE/"bundle.py", "BROKEN_SUPERVISOR") + marker)
            damaged = sha(body.encode()[:-1])
        else:
            marker = 'return {"schema": STATUS_SCHEMA,'
            require(body.count(marker) == 1, "unexpected status implementation")
            body = body.replace(marker, marker+' "committed_steps": sum(s["step"] for s in services),')
        hashes[kind] = sha(body.encode())
        text = re.sub(r'(?m)^version = "[^"]*"', f'version = "{version}"',
                      (SERVICE/"kagiroi-live-swap.toml").read_text(encoding="utf-8"), count=1)
        hashes[kind+"_package"] = package(text, {"bin/"+SUPERVISOR:body})
    return hashes, damaged


def unique(pairs):
    obj = dict(pairs)
    require(len(pairs) == len(obj), "ambiguous state")
    return obj


def verify(record, challenge, driver_pid):
    require(type(challenge) is str and re.fullmatch("[a-f0-9]{32}", challenge), "unbound challenge")
    hashes, damaged = fixtures()
    expected = dict(**FLAGS, schema="kagiroi.self_host.swap.v2", challenge=challenge, driver_pid=driver_pid,
                    exit_code=0, hashes=hashes)
    check({k:record[k] for k in expected}, expected)
    session = record["session"]
    require(type(session) is str and re.fullmatch("[a-f0-9]{8}", session), "unbound session")
    supervisor, worker, pump = (record[k+"_pid"] for k in ("supervisor","worker","pump"))
    pids = [driver_pid, supervisor, worker, pump]
    require(all(type(p) is int and 0 < p < 1 << 32 for p in pids) and len(set(pids)) == 4, "pid reuse")
    elapsed = record["elapsed_ns"]
    require(type(elapsed) is int and 0 < elapsed <= 180_000_000_000, "handoff time")
    for key, count in (("replies",9), ("acknowledgements",14), ("transfers",2), ("records",9)):
        require(type(record[key]) is list and len(record[key]) == count, "handoff shape")
    work = dict(challenge=challenge, period=0.01, show_every=1000)
    base = dict(protocol="kagiroi.service.v1", job=WORKER, generation=1)
    frames = record["acknowledgements"]
    check(frames[0], [worker, dict(**base, op="resume", step=0, input=work, checkpoint=None)])
    checkpoints = {}
    for n in range(1,7):
        checkpoints[n] = dict(count=n, by="1.0.0")
        check(frames[2*n-1], [worker,dict(**base, op="checkpoint", step=n-1, state=checkpoints[n])])
        check(frames[2*n], [worker,dict(**base, op="ack", step=n)])
    check(frames[-1], [worker,dict(op="eof")])

    # Compare both isolated runs to the independently known six commands,
    # then to the live pipe. Reuse of a live or rehearsal identity is invalid.
    sessions = {session}
    seen_pids = set(pids)
    comparisons = []
    for shadow, (version, kind) in zip(record["comparison"], (("0.1.0","swapd"), ("0.2.0","successor")), strict=True):
        sid, owner, counter = shadow["session"], shadow["pid"], shadow["worker_pid"]
        require(type(sid) is str and re.fullmatch("[a-f0-9]{8}", sid) and sid not in sessions
                and all(type(p) is int and 0 < p < 1 << 32 and p not in seen_pids for p in (owner,counter))
                and owner != counter, "unisolated comparison")
        sessions.add(sid)
        seen_pids.update((owner,counter))
        check([shadow["version"], shadow["program_sha256"]], [version,hashes[kind]])
        check(shadow["acknowledgements"], [[counter,frame] for _,frame in frames])
        for op, reply in zip(("start","status","quit"), shadow["replies"], strict=True):
            check({k:v for k,v in reply.items() if k != "result"},
                  dict(schema="kagiroi.live_swap.reply.v1", id=challenge+"-"+op, op=op, ok=True))
            result = reply["result"]
            if op == "status":
                check([result[k] for k in ("schema","session","pid","supervisor","last_seq","set_aside","installed")],
                      ["kagiroi.live_swap.status.v1", sid,owner,version,2,[],[WORKER+" 1.0.0"]])
                check(result.get("committed_steps"), 6 if kind == "successor" else None)
                check(result["services"], [dict(service=WORKER,current="1.0.0",stable="1.0.0",pid=counter,previous=None,
                      generation=1,step=6,checkpoint=checkpoints[6],effect_open=False,stopped=None,trial=None,
                      pending=None,host_pid=None,versions=["1.0.0"])])
            else:
                check(result, dict(accepted=True, service=WORKER,version="1.0.0") if op=="start" else dict(accepted=True))
        comparisons.append(dict(session=sid, supervisor_pid=owner, worker_pid=counter, program_sha256=hashes[kind],
                                frames_sha256=sha(encode(shadow["acknowledgements"]))))

    rows = record["records"]
    times = []
    versions = ["0.1.0", "0.2.0", "0.2.0"]
    installs = [(WORKER,"1.0.0","counter"), (SUPERVISOR,"0.2.0","successor"), (SUPERVISOR,"0.3.0","broken")]
    events = [("installed", None, ver, "preloaded") for _,ver,_ in installs] + [
        ("started", None, "1.0.0", "first_start"),
        ("supervisor_swapping", "0.1.0", "0.2.0", None),
        ("supervisor_applied", "0.1.0", "0.2.0", None),
        ("refused", None, None, "監督の実行ファイルを照合できません"),
        ("supervisor_swapping", "0.2.0", "0.3.0", None),
        ("supervisor_rolled_back", "0.3.0", "0.2.0", "successor_failed:RuntimeError")]
    for seq, (row, event) in enumerate(zip(rows, events, strict=True), 1):
        check([row[k] for k in ("seq","schema","session","supervisor","event","from","to","reason",
                                "role","acceptance_eligible","release_proof")],
              [seq,"kagiroi.live_swap.record.v1",session,versions[int(seq>=6)],*event,
               "diagnostic_fallback",False,False])
        times.append(row["monotonic_ms"])
        if seq < 4:
            name, version, kind = installs[seq-1]
            check([row["service"],row["package"]], [name,dict(name=name,version=version,
                                                             sha256=expected["hashes"][kind+"_package"])])
        elif seq == 4:
            check([row["service"], row["step"], row["generation"]], [WORKER,0,1])
        elif seq == 7:
            check([row["service"],row["step"],row["generation"],row["request"],row["code"]],
                  [None,None,None,"swap-supervisor","LIVE_SWAP_ENTRY_CHANGED"])
        else:
            check([row["service"], row["step"], row["generation"], row["workers"]], [None,None,None,{WORKER:worker}])
    require(all(type(t) is int and t >= 0 for t in times) and sorted(times) == times
            and (times[-1]-times[0])*1_000_000 <= elapsed+1_000_000, "invalid observation order")
    latency = rows[5]["timings_ms"]["exec_to_healthy"]
    require(type(latency) is int and 0 <= latency <= 10000, "unhealthy successor")

    ops = ["start", "status"] + ["swap-supervisor", "status"]*3 + ["quit"]
    observed = {2:(2, 4, "0.1.0"), 4:(4, 6, "0.2.0"), 6:(4, 7, "0.2.0"), 8:(6, 9, "0.2.0")}
    state_hashes = []
    for n, reply in enumerate(record["replies"], 1):
        ident = challenge+"-"+str(n)
        if n == 5:
            check(reply, dict(id=ident, schema="kagiroi.live_swap.reply.v1", op=ops[n-1], ok=False,
                              code="LIVE_SWAP_ENTRY_CHANGED", message=events[6][3],
                              hint="元の監督を維持し、検証済みのパッケージを確認する"))
            continue
        check({k:v for k,v in reply.items() if k != "result"},
              dict(id=ident,schema="kagiroi.live_swap.reply.v1",op=ops[n-1],ok=True))
        result = reply["result"]
        if n == 1:
            check(result,dict(accepted=True,service=WORKER,version="1.0.0"))
        elif n == 9:
            check(result,dict(accepted=True))
        elif n in observed:
            step, seq, current = observed[n]
            check([result[k] for k in ("schema","session","pid","supervisor","last_seq","set_aside")],
                  ["kagiroi.live_swap.status.v1",session,supervisor,current,seq,[]])
            check(result["services"], [dict(service=WORKER,current="1.0.0",stable="1.0.0",pid=worker,previous=None,
                  generation=1,step=step,checkpoint=checkpoints[step],effect_open=False,stopped=None,trial=None,
                  pending=None,host_pid=None,versions=["1.0.0"])])
            check(result.get("committed_steps"), step if current=="0.2.0" else None)
            check(result["installed"], sorted(name+" "+version for name,version,_ in installs))
            t = result["monotonic_ms"]
            require(type(t) is int and times[seq-1] <= t and (seq==9 or t <= times[seq]), "status order")
        else:
            i, step, seq = {3:(0, 2, 5), 7:(1, 4, 8)}[n]
            version = installs[i+1][1]
            check(result,dict(accepted=True,to=version,watch=dict(op="status")))
            row = record["transfers"][i]
            wire = row["state_wire"].encode()
            digest = sha(wire)
            state = json.loads(wire, object_pairs_hook=unique)
            child, = state["services"]
            proc = child["worker"]
            job = dict(work=work,step=step,checkpoint=checkpoints[step],effect_open=False,result=None,finished=False)
            check([state[k] for k in ("schema","written_by","session","accept_id","seq","set_aside",
                                     "pending_lines","partial_b64","store_asked")],
                  ["kagiroi.live_swap.supervisor_state.v1",versions[i],session,ident,seq,[],[],"",[]])
            check(state["successor"]["entry_sha256"], hashes[installs[i+1][2]])
            check([p["entry_sha256"] for p in state["packages"]],
                  [hashes["monitor"], hashes["successor"], hashes["broken"]])
            check([state["successor"]["version"],state["pump"]["pid"],child["name"],child["restarts"],child["job"],
                   proc["pid"],proc["version"],proc["generation"],proc["pending_b64"]],
                  [version,pump,WORKER,0,job,worker,"1.0.0",1,""])
            check([[p["name"],p["version"],p["digest"]] for p in state["packages"]],
                  [[name,v,expected["hashes"][kind+"_package"]] for name,v,kind in installs])
            check({k:v for k,v in row.items() if k!="state_wire"}, dict(state_sha256=digest, written_by=versions[i],
                  accept_id=ident, seq=seq, session=session, successor=version, pump_pid=pump, worker_pid=worker,
                  worker_generation=1, job=job))
            state_hashes.append(digest)
    require(len(set(state_hashes)) == 2, "reused state")
    check(record["preflight"], dict(damaged_sha256=damaged, retained_sha256=state_hashes[0]))
    return dict(**FLAGS, schema="kagiroi.self_host.swap_review.v2", preflight_rejected=True,
                comparisons=comparisons, inherited_steps=[4,4,6], challenge=challenge, driver_pid=driver_pid,
                supervisor_pid=supervisor, worker_pid=worker, pump_pid=pump, session=session,
                state_sha256=state_hashes, hashes=expected["hashes"], commits=6, automatic_rollback=True,
                handoff_ms=latency, rollback_ms=times[8]-times[7], elapsed_ns=elapsed)


if __name__ == "__main__":
    request = sys.stdin.buffer.read(65537)
    require(len(request) <= 65536, "oversized journal")
    print(json.dumps(verify(**json.loads(request, object_pairs_hook=unique)), allow_nan=False))
