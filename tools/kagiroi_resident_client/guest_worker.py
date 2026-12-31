#!/usr/bin/python3.11 -I
"""Offline Dawn guest. Two persistent learners, one immutable input package.

Only the supervisor reads the keyboard or writes the result volume. Child
processes keep their own model between rounds and exchange data over pipes.
"""
import hashlib
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.abspath(__file__))
JOURNALS = "/home/.kagiroi/guest-team"
sys.path.insert(0, ROOT)
import guest_learning as learning


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def check(ok):
    if not ok:
        raise ValueError("inconsistent trial")


def first_version(source, test):
    pos = source.rindex("}")
    return source[:pos] + test["addition"] + source[pos:]


def second_version(first, patch):
    check(first.count(patch["before"]) == 1)
    return first.replace(patch["before"], patch["after"], 1)


def send(fd, value):
    data = json.dumps(value, separators=(",", ":"), allow_nan=False).encode() + b"\n"
    check(len(data) <= 4092)
    data = len(data).to_bytes(4, "big") + data
    while data:
        n = os.write(fd, data)
        check(n > 0)
        data = data[n:]


def receive(fd):
    # Neighbouring messages can be queued before the parent wakes up.
    def exact(length):
        data = b""
        while len(data) < length:
            part = os.read(fd, length - len(data))
            check(part)
            data += part
        return data

    count = int.from_bytes(exact(4), "big")
    check(0 < count <= 4092)
    return json.loads(exact(count))


def worker(role, req, reply, job, source):
    spec = job["spec"]
    pid = os.getpid()

    def announce(phase, **data):
        send(reply, dict(agent=role, pid=pid, phase=phase, **data))

    announce("ready", source=sha(source))
    if role == "Nagi":
        check(receive(req) == "plan")
        model = learning.plan(source, spec)
        announce("plan", plan=model)
    else:
        model = receive(req)
        check(learning.plan(source, spec) == model)
    current = first_version(source, model)
    announce("tests", content=sha(current))
    receipt = receive(req)
    if receipt.startswith("f"):
        check(receipt[65:] == model["test"])
        if role == "Nagi":
            announce("diagnosis", failed=model["test"], probe=model["evidence"]["probe"],
                     receipt=receipt[1:65])
            patch = receive(req)
            check(learning.audit(source, spec, model, patch))
        else:
            check(receive(req) == model["test"])
            patch = learning.repair(source, spec, model, receipt[65:])
            announce("repair", patch=patch, receipt=receipt[1:65])
        current = second_version(current, patch)
        announce("reviewed", content=sha(current))
        receipt = receive(req)
    check(re.fullmatch("[pn][a-f0-9]{64}", receipt))
    announce("finish", receipt=receipt[1:], passed=receipt[0] == "p", content=sha(current))


def start(role, job, source, peers):
    read, write = os.pipe()
    back, reply = os.pipe()
    pid = os.fork()
    if not pid:
        try:
            os.close(write)
            os.close(back)
            for _, old_write, old_back in peers.values():
                os.close(old_write)
                os.close(old_back)
            worker(role, read, reply, job, source)
        except BaseException:
            os._exit(1)
        os._exit(0)
    os.close(read)
    os.close(reply)
    peers[role] = pid, write, back


def feedback(test=None):
    line = sys.stdin.readline(140).rstrip("\n")
    check(re.fullmatch("[pn][a-f0-9]{64}", line) or
          (test and re.fullmatch("f[a-f0-9]{64}", line[:65]) and line[65:] == test))
    return line

def run(job, source, peers):
    from journal import Journal

    name = job["run"]
    arch = os.uname().machine
    check(arch == "aarch64" and sha(source) == job["source"])
    # One fresh package disk per Task. Do not mix an earlier run's journals.
    os.makedirs(JOURNALS, mode=0o700, exist_ok=False)
    print("Kagiroi    /    Offline learning    /    " + arch)
    print("Task " + job["task"][5:21] + "    " + job["path"].split("/")[-1])
    rows = [dict(**job, arch=arch, supervisor=os.getpid())]
    for role in ("Nagi", "Sora"):
        start(role, job, source, peers)

    def fetch(role, phase):
        pid, _, back = peers[role]
        row = receive(back)
        check((row["agent"], row["pid"], row["phase"]) == (role, pid, phase))
        rows.append(row)
        return row

    def tell(role, data):
        send(peers[role][1], data)

    def publish(index):
        with open(os.path.join(JOURNALS, "agents-" + index), "xb", buffering=0) as stream:
            report = Journal(stream, sha(name + index))
            for row in rows:
                report.add(row)
            report.close()
        rows.clear()

    for role in peers:
        pid = fetch(role, "ready")["pid"]
        print(f"  {role}   PID {pid}   " + ("Decision tree" if role == "Nagi" else "Program synthesis"))
    tell("Nagi", "plan")
    plan = fetch("Nagi", "plan")["plan"]
    print("Nagi   Learned from", plan["evidence"]["samples"], "examples")
    print("       Check the boundary at", plan["evidence"]["probe"])
    tell("Sora", plan)
    for role in peers:
        fetch(role, "tests")
    print("Sora   v1  Added", plan["test"])
    print("       Waiting for isolated tests ...")
    publish("1")
    verdict = feedback(plan["test"])
    for role in peers:
        tell(role, verdict)
    if verdict.startswith("f"):
        seen = fetch("Nagi", "diagnosis")
        print("FAIL   v1 ", seen["failed"])
        print("Nagi   Disagreement at", seen["probe"])
        tell("Sora", seen["failed"])
        patch = fetch("Sora", "repair")["patch"]
        counts = patch["evidence"]
        print("Sora  ", counts["consistent"], "of", counts["searched"], "conditions fit")
        print("       v2  " + patch["predicate"])
        tell("Nagi", patch)
        for role in peers:
            fetch(role, "reviewed")
        print("Nagi   Guard matches tree. Same tests.")
        print("       Waiting for isolated tests ...")
        publish("2")
        verdict = feedback()
        for role in peers:
            tell(role, verdict)
    for role in peers:
        fetch(role, "finish")
    for role in list(peers):
        pid, write, back = peers[role]
        os.close(write)
        os.close(back)
        waited, status = os.waitpid(pid, 0)
        del peers[role]
        check((waited, status) == (pid, 0))
        rows.append(dict(exited=pid, status=status))
    print("PASS   Ready for owner review" if verdict[0] == "p" else "STOP   Not passed")
    print("       Both residents finished. No activation.")
    publish("done")


def main():
    with open(ROOT + "/task.json", "rb") as f:
        job = json.load(f)
    with open(ROOT + "/source.rs", "rb") as f:
        source = f.read().decode()
    peers = {}
    try:
        run(job, source, peers)
    finally:
        for pid, write, back in peers.values():
            os.close(write)
            os.close(back)
            os.waitpid(pid, 0)


if __name__ == "__main__":
    main()
