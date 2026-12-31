"""Reboot a private copy. Check provenance both before and after using it."""

import shutil

import journal
from evolution import experiment, pack, replay, session
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_home, read_json, witness, write_json
from evolution.transcript import Replay


def keyboard():
    return pack.keyboard(" cold")


def fork_disk(work, source):
    # The input path and its final contents are evidence. Never write to them.
    work.mkdir(mode=0o700, parents=True)
    for path in ("disk.img", "pack.json", "trial.kpkg/tree", "trial.kpkg/manifest.toml",
                 "trial.kpkg/signature.toml", "store/profiles/system/generations/1.toml",
                 "store/profiles/user/generations/1.toml"):
        (work / path).parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(source / path, work / path)
    shutil.copytree(source / "payload", work / "payload")
    write_json(work / "input.json", keyboard())


def run(work, source, boot, frozen, verify):
    cfg, rows, indexes = pack.files(source, boot, None)
    trial = experiment.cold_trial(cfg)
    prior = read_json(source / "end.json")["home"]
    check(trial["prior"] == frozen["trial"] and file_sha(source / "disk.img") == prior, "wrong source")
    if not verify:
        fork_disk(work, source)
        write_json(work / "sealed.json", {"trial": experiment.identity(trial), "disk": witness(work)})
    equal(read_json(work / "input.json"), keyboard(), "unexpected cold boot arguments")
    disk = read_json(source / "sealed.json")["disk"]
    equal(witness(work), {**disk, "input": file_sha(work / "input.json")}, "changed learning package")
    if not verify:
        session.run_disk(work, trial, frozen=frozen, prior=prior)
    end = session.verify(work, trial, prior=prior)
    equal([end[k] for k in ("generation", "machine")], [frozen["generation"], frozen["machine"]],
          "changed system on reboot")
    home = read_home(work)
    # Even after writing new data, the old chain must be recoverable.
    equal(journal.recover(home, cfg["run"]), journal.recover(read_home(source), cfg["run"]),
          "learning history mutated")
    old = pack.encode({"trial": frozen["trial"], "policy": frozen["policy"]})
    check(old in home, "learned policy disappeared")
    events = journal.recover(home, trial["run"])
    io = Replay(events, trial, home)
    experiment.restored(io, cfg, indexes, frozen["policy"])
    io.finish(frozen["policy"])
    score, _ = replay.score(io.by_label("restored"), rows, 100)
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_cold.v2", "learned": experiment.identity(frozen),
            "trial": io.trial, "score": score, "events_sha256": experiment.identity(events),
            "run_witness": experiment.identity(end)}
