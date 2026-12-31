"""Acquire one disposable guest. The MCP server never imports this launcher."""

from pathlib import Path
import secrets
import shutil
import time

import bundle
import journal
import owner
import sampling
from evolution import experiment, pack, session
from evolution.image import (DIAGNOSTIC, equal, file_sha, read_home, read_json,
                             witness, write_json)
from sampling import require
from scope import MAX_SAMPLES, STEP_MS

HERE = Path(__file__).resolve().parent
PAYLOAD = {"guest.py": HERE / "guest_sampler.py", "scope.py": HERE / "scope.py",
           "probe.py": bundle.HERE / "probe.py", "journal.py": bundle.HERE / "journal.py"}


def settings(run, image, samples, screen, follow, share, ttl):
    require(sampling.number(samples, 1, MAX_SAMPLES) and type(screen) is bool and type(follow) is bool)
    require(sampling.number(ttl, 1, owner.MAX_SECONDS))
    return {"role": "guest_view", "run": run, "boot_image": image, "samples": samples,
            "screen": screen, "follow": follow, "share": owner.selection(share), "ttl": ttl,
            "sampler": {name: file_sha(path) for name, path in PAYLOAD.items()}}


def check_inputs(work, cfg):
    folder = work / "payload"
    equal(cfg, settings(cfg["run"], cfg["boot_image"], cfg["samples"], cfg["screen"],
                        cfg["follow"], cfg["share"], cfg["ttl"]), "unexpected probe")
    require({p.name for p in folder.iterdir()} == {*PAYLOAD, "trial.json"})
    for name in PAYLOAD:
        require(file_sha(folder / name) == cfg["sampler"][name])
    equal(read_json(folder / "trial.json"), cfg, "unexpected guest settings")
    equal(read_json(work / "input.json"), pack.keyboard(), "unexpected desktop input")
    require(len(bytes.fromhex(cfg["run"])) == 32)


def prepare(work, samples, screen, follow, share, ttl):
    image = bundle.boot_digest()
    pack.check_system(image)
    cfg = settings(secrets.token_hex(32), image, samples, screen, follow, share, ttl)
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    folder = work / "payload"
    folder.mkdir(mode=0o700)
    for name, src in PAYLOAD.items():
        shutil.copyfile(src, folder / name)
    (folder / "guest.py").chmod(0o755)
    write_json(folder / "trial.json", cfg)
    bundle.disk(work, folder, 1000)
    check_inputs(work, cfg)
    require(journal.MAGIC not in read_home(work))
    write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    return cfg


def scoped_view(cfg, batches, rgb, *, finished):
    """Check that the sampler itself respected the selected optional probes."""
    share = cfg["share"]
    for batch in batches:
        header = batch[0]
        require("services" in share or header["services"] is None)
        if "processes" not in share:
            require(header["observer_tids"] is None and header["observer_fds"] is None)
            tasks = [task for row in batch if "tasks" in row for task in row["tasks"]]
            require(all(all(v is None for k, v in task.items() if k != "pid") for task in tasks))
            require("events" in share or len(tasks) == 1)
        if "resources" not in share:
            allowed = {"MemFree"} if "events" in share else set()
            require(header["memory_kib"].keys() <= allowed)
    view = sampling.present(cfg["run"], batches, sampling.screen_of(rgb), finished=finished)
    require("text" in share or all("text" not in f for f in view["files"]))
    return view


class Observer:
    """A live subscriber can see completed samples only, never pending disk writes."""

    def __init__(self, work, cfg):
        self.work = work
        self.cfg = cfg
        self.previous = []
        self.last = None
        self.final = None
        self.export_sha = None

    def start_export(self, *, follow):
        # No grant is active while the broker waits its turn. The clock starts
        # only when the first complete observation is ready to share.
        if self.export_sha is not None:
            return
        cfg = self.cfg
        policy = owner.descriptor(cfg["run"], cfg["follow"], screen=cfg["screen"],
                                  samples=cfg["samples"], share=cfg["share"], ttl=cfg["ttl"])
        self.export_sha = owner.put(self.work, "export.json", policy)
        if follow:
            owner.put(self.work, "follow.json", owner.client(self.work, cfg["run"], self.export_sha))
            print("Local MCP client settings in", self.work / "follow.json", flush=True)
            print(owner.LIFETIME, flush=True)

    def __call__(self, done, rgb):
        now = time.monotonic()
        if self.last is None:
            self.started = now
        if not done:
            require(now < self.started + 90 + self.cfg["samples"] * STEP_MS / 1000 * 2)
            if self.last is not None and now - self.last < 0.8:
                return
        self.last = now
        require((rgb is not None) == self.cfg["screen"])
        if not done and not self.cfg["follow"]:
            return
        raw = read_home(self.work)
        batches = sampling.groups(raw, self.cfg["run"], self.cfg["samples"], done)
        require(len(batches) >= len(self.previous))
        equal(batches[:len(self.previous)], self.previous, "sample history changed")
        if not done and len(batches) == len(self.previous):
            return
        view = scoped_view(self.cfg, batches, rgb, finished=done)
        if done:
            self.final = view
            if rgb is not None:
                with (self.work / "frame.rgb").open("xb") as stream:
                    stream.write(rgb)
        else:
            self.previous = batches
            self.start_export(follow=True)
            owner.put(self.work, "view.json", view, replace=True)


def evidence(work, cfg, prior):
    """Re-read the sealed image, exact machine, broker result and guest journal."""
    check_inputs(work, cfg)
    end = session.verify(work, cfg, prior=prior)
    run = cfg["run"]
    samples = sampling.groups(read_home(work), run, cfg["samples"], True)
    raw = None
    frame = work / "frame.rgb"
    if cfg["screen"]:
        require(not frame.is_symlink() and frame.stat().st_size == 1280 * 720 * 3)
        raw = frame.read_bytes()
    else:
        require(not frame.exists() and not frame.is_symlink())
    view = scoped_view(cfg, samples, raw, finished=True)
    with owner.open_dir(work) as parent:
        policy, _ = owner.policy_file(parent, run)
    require(policy["share"] == cfg["share"] and policy["ttl_seconds"] == cfg["ttl"]
            and all(policy[k] == cfg[k] for k in ("samples", "screen", "follow")))
    report = {"schema": "kagiroi.guest.capture.v1", **DIAGNOSTIC,
              "export_sha256": experiment.identity(policy),
              "share": policy["share"], "screen": cfg["screen"], "follow": cfg["follow"],
              "expires_unix_ns": policy["issued_unix_ns"] + policy["ttl_seconds"] * owner.NS,
              "effect_class": "local_offline_guest", "authorization_mode": "explicit_capture",
              "scope": "dedicated_guest", "evidence_root": "end.json",
              "rollback": "guest_stopped_export_revocable", "session": run,
              "generation": end["generation"], "boot_image": end["image"],
              "end_sha256": file_sha(work / "end.json"), "prior_disk_sha256": prior,
              "view_sha256": experiment.identity(view),
              "frame_rgb_sha256": file_sha(frame) if cfg["screen"] else None,
              "samples": len(samples), "elapsed_ms": view["elapsed_ms"]}
    return view, report


def verify(work):
    cfg = read_json(work / "payload/trial.json")
    report = read_json(work / "capture.json")
    prior = report["prior_disk_sha256"]
    require(isinstance(prior, str) and len(bytes.fromhex(prior)) == 32)
    view, expected = evidence(work, cfg, prior)
    equal(report, expected, "observation receipt changed")
    require(file_sha(work / "view.json") == report["view_sha256"])
    equal(view, read_json(work / "view.json"), "view changed")
    if cfg["share"] == list(owner.SHARES):
        equal(sampling.summary(view), read_json(work / "summary.json"), "projection changed")
    else:
        summary = work / "summary.json"
        require(not summary.exists() and not summary.is_symlink())
    return report


def capture(work, samples, screen, follow, share, ttl):
    cfg = prepare(work, samples, screen, follow, share, ttl)
    observer = Observer(work, cfg)
    prior = file_sha(work / "disk.img")
    try:
        session.run_disk(work, cfg, frozen=None, prior=prior, observe=observer, screen=screen)
        observer.start_export(follow=False)
        view, report = evidence(work, cfg, prior)
        require(report["export_sha256"] == observer.export_sha)
        equal(observer.final, view, "final observation changed")
        if cfg["share"] == list(owner.SHARES):
            owner.put(work, "summary.json", sampling.summary(view))
        owner.put(work, "capture.json", report)
        sha = owner.put(work, "view.json", view, replace=True)
        require(sha == report["view_sha256"])
        if owner.active(work, cfg["run"], observer.export_sha):
            owner.put(work, "client.json", owner.client(work, cfg["run"], observer.export_sha, sha))
        return report
    except BaseException:
        # A failed observation is never offered again, even if a partial
        # sample was briefly visible to an explicitly attached client.
        try:
            if observer.export_sha is not None:
                owner.revoke(work, cfg["run"])
        except owner.Revoked:
            pass
        raise
