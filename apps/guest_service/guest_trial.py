"""Exercise the installed services. Supply a unique challenge as the first argument."""
import hashlib
import json
import os
import signal
import subprocess
import sys
import tempfile


# A separate process intercepts the first successful checkpoint of the
# installed index service. It drops a completed input and really blocks on an
# empty pipe. Only the supervisor has the write end. No fault hook is installed
# in the production service.
ADAPTER = r"""
import json
import os
import runpy
import sys

directory, index, mode = sys.argv[1:]

class Observer:
    generation = None

    def readline(self, size=-1):
        line = sys.stdin.readline(size)
        frame = json.loads(line)
        if frame["op"] == "resume":
            self.generation = frame["generation"]
            with open(directory + "/seen", "a") as stream:
                print(self.generation, os.getpid(), frame["step"], file=stream)
        elif self.generation == 1:
            os.unlink(directory + "/first")
            os.read(0, 1)
        return line

if mode == "index":
    runpy.run_path(index)["index"](Observer(), sys.stdout)
else:
    frame = json.loads(Observer().readline())
    identity = {k: frame[k] for k in ("protocol", "job", "generation", "step")}
    print(json.dumps(dict(identity, op="begin_effect")), flush=True)
    if json.loads(sys.stdin.readline()) != dict(identity, op="ack"):
        raise ValueError("effect was not granted")
    with open(directory + "/count", "ab") as target:
        target.write(b"1")
    os.read(0, 1)
"""


def check(condition, reason):
    if not condition:
        raise ValueError(reason)


def stopped(attempt):
    # POSIX hosts encode death by signal as -9 in subprocess. Kagiroi's
    # Linux compatibility layer exposes 128+9. Neither code alone proves a kill.
    return (attempt["end"] == "deadline" and attempt.get("signal_sent") == signal.SIGKILL
            and attempt["wait_status"] in (-signal.SIGKILL, 128 + signal.SIGKILL))


def attempt(nonce, supervisor, directory, adapter_path, index, mode, paths):
    log_path = os.path.join(directory, "seen")
    with open(log_path, "w"):
        pass
    py = sys.executable
    command = [py, "-I", "-S", supervisor, "--input", "-", "--job", nonce + "-" + mode,
               "--timeout", "8", "--", py, "-I", "-S", adapter_path, directory, index, mode]
    run = subprocess.run(command, input=json.dumps(paths).encode(), stdout=subprocess.PIPE)
    report = json.loads(run.stdout)
    with open(log_path) as log:
        seen = [list(map(int, row.split())) for row in log]
    check(seen == [[a["generation"], a["pid"], a["start_step"]] for a in report["attempts"]],
          "the worker observations do not match the supervisor")
    return {"code": run.returncode, "report": report, "seen": seen}


def trial(nonce, supervisor, index):
    with tempfile.TemporaryDirectory() as directory:
        paths = [os.path.join(directory, name) for name in ("first", "next")]
        chain = bytes(32)
        for i, path in enumerate(paths):
            data = f"{nonce}/{i}".encode()
            with open(path, "wb") as out:
                out.write(data)
            chain = hashlib.sha256(chain + hashlib.sha256(data).digest()).digest()
        # exec on the guest has a per-argument length limit.
        adapter_path = os.path.join(directory, "service.py")
        with open(adapter_path, "x") as script:
            script.write(ADAPTER)
        index_run = attempt(nonce, supervisor, directory, adapter_path, index, "index", paths)
        effect_run = attempt(nonce, supervisor, directory, adapter_path, index, "effect", paths)

        report = index_run["report"]
        first, second = report["attempts"]
        check(stopped(first) and second["start_step"] == 1, "missing termination or checkpoint")
        check(first["pid"] != second["pid"] and not os.path.exists(paths[0]), "input or PID reused")
        check(report["status"] == "done" and report["result"] == {"files": 2, "sha256": chain.hex()},
              "index does not match both original file contents")
        with open(os.path.join(directory, "count"), "rb") as stream:
            effects = stream.read()
        check(effects == b"1" and effect_run["report"]["status"] == "outcome_unknown",
              "uncertain write redelivered or reported as successful")
        check(len(effect_run["seen"]) == 1 and effect_run["code"] == 1
              and stopped(effect_run["report"]["attempts"][0]), "uncertain service was restarted")
        return dict(schema="kagiroi.service.handoff_trial.v1", nonce=nonce, machine=os.uname().machine,
                    controller=os.getpid(), input_removed=True, external_effects=len(effects),
                    index=index_run, effect=effect_run)


if __name__ == "__main__":
    paths = sys.argv[2:] or ["/usr/bin/kagiroi-service", "/usr/bin/kagiroi-file-index"]
    print(json.dumps(trial(sys.argv[1], *paths), separators=(",", ":")), flush=True)
