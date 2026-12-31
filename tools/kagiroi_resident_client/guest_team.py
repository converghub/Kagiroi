"""Drive one offline, two-process Kagiroi team from a scoped Task invitation.

The Mac owns Task admission and the isolated Rust checks. The guest gets
only one source file, numerical examples and public identifiers. Its home
partition is read only on this side. No external model, credential or NIC is attached.
"""
import argparse
import concurrent.futures
from contextlib import closing
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import sys
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RESOLVER = ROOT / "apps/abi_resolver"
sys.path[:0] = [str(HERE), str(RESOLVER), str(ROOT / "scripts")]
import bundle
from evolution import image
import guest_learning as learning
import guest_worker as worker
import journal
import kagiroi_dawn_record as dawn
import kagiroi_update as update
import team
from team import digest, event, require

ROLES = {"reader": "Nagi", "writer": "Sora"}
COMMAND = "run python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py"


def equal(a, b):
    require(journal.encode(a) == journal.encode(b), "guest_record_mismatch")


def pack(work, job, source):
    folder = work / "payload"
    folder.mkdir()
    for name in ("journal.py", "probe.py"):
        shutil.copyfile(RESOLVER / name, folder / name)
    shutil.copyfile(HERE / "guest_worker.py", folder / "guest.py")
    (folder / "guest.py").chmod(0o755)
    shutil.copyfile(HERE / "guest_learning.py", folder / "guest_learning.py")
    (folder / "source.rs").write_bytes(source.encode())
    image.write_json(folder / "task.json", job)
    bundle.disk(work, folder, None)
    steps = [{"op": "wait", "ms": 12000}, *bundle.typed(COMMAND), {"op": "wait", "ms": 2000}]
    image.write_json(work / "input.json", dict(version=1, steps=steps))
    return image.witness(work)


class Session:
    """Validate each sealed guest journal before accepting its next action."""

    def __init__(self, job, source):
        self.job, self.source = job, source
        self.pids = {}
        self.spec = job["spec"]
        self.proposal = source
        self.test = None
        self.verdicts = []

    def agents(self, rows, phase, **extra):
        for row, role in zip(rows, ROLES.values(), strict=True):
            equal(row, dict(agent=role, pid=self.pids[role], phase=phase, **extra))

    def first(self, rows):
        require(not self.pids and not self.verdicts and len(rows) == 6, "first_record_required")
        parent = rows[0]["supervisor"]
        equal(rows[0], dict(**self.job, arch="aarch64", supervisor=parent))
        pids = [parent, rows[1]["pid"], rows[2]["pid"]]
        require(all(type(v) is int and v > 0 for v in pids) and len(set(pids)) == 3, "wrong_pids")
        self.pids = dict(zip(ROLES.values(), pids[1:]))
        self.agents(rows[1:3], "ready", source=digest(self.source))
        # Replay only after receiving the proposal. No host-generated candidate
        # or expected predicate is installed on the disk.
        self.test = rows[3]["plan"]
        equal(rows[3], dict(agent="Nagi", pid=self.pids["Nagi"], phase="plan",
                            plan=learning.plan(self.source, self.spec)))
        self.proposal = worker.first_version(self.source, self.test)
        self.agents(rows[4:], "tests", content=digest(self.proposal))

    def second(self, rows):
        require(len(rows) == 4 and len(self.verdicts) == 1 and self.verdicts[0][0] == "f",
                "test_failure_required")
        receipt = self.verdicts[0][1:65]
        equal(rows[0], dict(agent="Nagi", pid=self.pids["Nagi"], phase="diagnosis",
                            failed=self.test["test"], probe=self.test["evidence"]["probe"], receipt=receipt))
        patch = rows[1]["patch"]
        equal(rows[1], dict(agent="Sora", pid=self.pids["Sora"], phase="repair",
                            receipt=receipt, patch=patch))
        require(learning.audit(self.source, self.spec, self.test, patch), "guest_audit_failed")
        self.proposal = worker.second_version(self.proposal, patch)
        old_tests = worker.first_version(self.source, self.test).rsplit("#[cfg(test)]", 1)[1]
        require(self.proposal.endswith("#[cfg(test)]" + old_tests), "regression_test_changed")
        self.agents(rows[2:], "reviewed", content=digest(self.proposal))
        return patch

    def finish(self, rows):
        last = self.verdicts[-1]
        require(len(rows) == 4 and last[0] in "pn", "missing_terminal_receipt")
        self.agents(rows[:2], "finish", receipt=last[1:], passed=last[0] == "p",
                    content=digest(self.proposal))
        equal(rows[2:], [dict(exited=v, status=0) for v in self.pids.values()])


def test_name(path, name):
    # Only the conventional Rust src/<module>.rs or src/<module>/mod.rs
    # mapping. Unknown module layouts are not a reason to try another edit.
    parts = Path(path).with_suffix("").parts
    require("src" in parts and path.endswith(".rs"), "unknown_module")
    module = parts[len(parts) - parts[::-1].index("src"):]
    if module in (("lib",), ("main",)) or module[-1:] == ("mod",):
        module = module[:-1]
    return "::".join((*module, "tests", name))


def submit(pair, session, patch):
    text = session.proposal
    require(0 < len(text.encode()) <= team.MAX_BYTES and pair.rev == len(session.verdicts) < 2,
            "wrong_proposal")
    pair.check()
    test = session.test
    if not patch:
        evidence = test["evidence"]
        pair.reader.say(0, f"ゲストで{evidence['samples']}例から決定木を学習。"
                        f"入力 {evidence['probe']} で元の実装と食い違うと予測。")
        summary = "実装を保ち、件数を確認するテストを追加。"
        review = "全ての入力例が入っています。原本の動作を検査します。"
    else:
        pair.reader.say(1, f"隔離検査で {test['test']} が不合格。境界の扱いを再検討しました。")
        info = patch["evidence"]
        summary = (f"比較式を{info['searched']}通り調べ、{info['consistent']}通りが一致。"
                   f"「{patch['predicate']}」を使いました。")
        review = "決定木と式の境界を照合しました。版1のテストを保って再検査します。"
    pair.save_candidate(text)
    pair.writer.say(pair.rev, summary)
    pair.reader.say(pair.rev, review)
    pair.check()
    require(pair.writer.read(pair.path, pair.rev, "candidate") == text, "candidate_moved")
    failed = pair.validate()
    fixed = pair.latest
    token = digest(journal.encode(dict(job=session.job, version=pair.rev, sha256=digest(text),
                                       fixed=fixed)).decode())
    if not failed:
        return "p" + token
    if patch:
        return "n" + token
    tests = pair.reader.failed_tests(pair.rev, failed.get("failure_report"))
    name = test["test"]
    require(tests == [test_name(pair.path, name)], "unrelated_failure")
    return "f" + token + name


def next_report(work, session, index):
    # A journal is append-only. Partial disk writes are not messages. Require
    # the entire sequence and footer, then re-read it after the guest exits.
    key = digest(session.job["run"] + index)
    for _ in range(75):
        require(update.in_use(work / "disk.img"), "guest_not_running")
        try:
            return journal.recover(image.read_home(work), key)
        except ValueError as exc:
            require(str(exc) in ("missing or invalid footer", "missing record",
                                 "bad or duplicate record"), "corrupt_guest_journal")
        yield None
    raise team.Stop("guest_feedback_timeout")


def feedback(work, pair, session, records):
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
        for index in ("1", "2"):
            rows = yield from next_report(work, session, index)
            records[index] = rows
            image.write_json(work / (index + ".json"), rows)
            patch = session.first(rows) if index == "1" else session.second(rows)
            event("guest_proposed", pids=session.pids, revision=int(index), content=digest(session.proposal))
            # Keep recording the desktop while the Mac runs the isolated tests.
            checked = pool.submit(submit, pair, session, patch)
            while not checked.done():
                yield None
            verdict = checked.result()
            image.write_json(work / ("fixed-" + index + ".json"), pair.latest)
            session.verdicts.append(verdict)
            require(update.in_use(work / "disk.img"), "guest_not_running")
            yield verdict
            if verdict[0] != "f":
                break
        records["done"] = yield from next_report(work, session, "done")
        session.finish(records["done"])
        image.write_json(work / "done.json", records["done"])
        for _ in range(3):
            yield None


def operate(work, pair, spec):
    require(pair.limit == 2 and pair.path.endswith(".rs"), "two_checks_one_rust_file_required")
    job = dict(task=pair.writer.task, commit=pair.writer.base, path=pair.path, spec=spec,
               source=digest(pair.base), run=secrets.token_hex(32))
    session = Session(job, pair.base)
    before = pack(work, job, pair.base)
    image.write_json(work / "before.json", before)
    pair.check()
    records = {}
    with closing(feedback(work, pair, session, records)) as replies:
        code = dawn.main(["record", "--headless", "--renderer", "cpu", "--shared-guest-slot",
                          "--res", "1280x720", "--scale", "1", "--desktop-disk", str(work / "disk.img"),
                          "--script", str(work / "input.json"), "--out", str(work / "record"),
                          "--fps", "1", "--timeout-secs", "1650"], offline_feedback=replies)
    require(code == 0 and "done" in records and not update.in_use(work / "disk.img"), "guest_incomplete")
    equal(image.witness(work), before)
    raw = image.read_home(work)
    for key, rows in records.items():
        equal(journal.recover(raw, digest(job["run"] + key)), rows)
    passed = session.verdicts[-1][0] == "p"
    result = dict(schema="kagiroi.guest_team.v1", task=job["task"], run=job["run"], commit=job["commit"],
                  pids=session.pids, versions=len(session.verdicts), ack=session.verdicts,
                  sha256=digest(session.proposal), passed=passed, image=before, **image.DIAGNOSTIC)
    image.write_json(work / "session.json", result)
    event("guest_finished", **result)
    require(passed, "verification_not_passed")


def prepare(directory, examples):
    require(sys.version_info >= (3, 11), "python311_required")
    root = ROOT / "out/review"
    work = Path(os.path.abspath(directory))
    if work.parent == Path.cwd() and work.name not in (".", ".."):
        work = root / work.name
    require(root in work.parents and work == work.resolve() and not os.path.lexists(work),
            "new_private_trial_directory_required")
    require(examples.is_file() and examples.stat().st_size <= 4096, "bad_examples")
    spec = json.loads(examples.read_bytes(), object_pairs_hook=team.unique)
    require(type(spec) is dict and set(spec) == {"function", "argument", "examples"}, "bad_examples")
    require((ROOT / "out/broker/bin/kagiroi-broker").is_file(), "install_broker")
    admission = ROOT / ".git/kagiroi/host-admission.json"
    require(admission.is_file() and image.read_json(admission)["mode"] == "shared", "shared_slot_required")
    work.mkdir(mode=0o700, parents=True)
    return work, spec


def main():
    parser = argparse.ArgumentParser(description="Kagiroi 内でテストを作り、失敗例から反復条件を学習します。")
    parser.add_argument("--url", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--spec", type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    for signum in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(signum, signal.default_int_handler)
    try:
        work, spec = prepare(args.out, args.spec)
        os.chdir(ROOT)
        url = team.client.entrance_url(args.url)
        data = team.handoff(sys.stdin)
        deadline = time.monotonic() + 3300
        pair = team.Team(*(team.Resident(role, url, args.target, data, deadline) for role in team.ROLES))
        for person in pair.members:
            person.model = ROLES[person.role].lower()
        try:
            pair.join(data.pop("invites"))
            operate(work, pair, spec)
        finally:
            confirmed = pair.close()
        return 0 if confirmed else 1
    except team.Stop as exc:
        event("stopped", reason=str(exc))
    except KeyboardInterrupt:
        event("stopped", reason="interrupted")
    except Exception as exc:
        # Never log credentials, server payloads or a source excerpt.
        last = exc.__traceback__
        while last.tb_next:
            last = last.tb_next
        event("stopped", reason="guest_input_or_runtime_error", category=type(exc).__name__,
              location=last.tb_frame.f_code.co_name, line=last.tb_lineno)
    return 1


if __name__ == "__main__":
    sys.exit(main())
