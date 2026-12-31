"""One headless desktop boot and independent custody checks. Diagnostic only."""

import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

import bundle
import journal
from evolution import experiment, pack
from evolution.image import (DIAGNOSTIC, check, equal, file_sha, read_home, read_json,
                             regular, witness, write_json)

ROOT = bundle.ROOT
FLAGS = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64", "run", "--desktop",
         "--desktop-renderer", "cpu", "--qemu-extra=-qmp"]
INPUTS = ["--res", "1280x720", "--autoscript", "route 0\nstorage bootstrap",
          "--autoscript-delay", "12", "--no-build", "--headless", "--desktop-disk"]
EVIDENCE = ("terminal.json", "publication.json", "result.json", "flight.json",
            "boot/machine.json", "boot/index.json", "boot/logs/run-meta.json", "outcome.json")


def copy_broker_records(work, started):
    copy_command_records(work, started, work / "boot/run.log", desktop=True)


def copy_command_records(work, started, log, *, desktop=False):
    # The wrapper prints *locators* on completion. Never use log text for a
    # verdict or a score. The linked receipts themselves must cross-check.
    lines = log.read_text(errors="replace").splitlines()
    locations = [Path(s[9:]) for s in lines if s.startswith("evidence=") and s.endswith("/terminal.json")]
    check(len(locations) == 1, "ambiguous broker receipt")
    terminal = locations[0].resolve(strict=True)
    check(terminal.is_relative_to(ROOT / "out/run/build-broker/owner-artifacts-v2"),
          "unexpected receipt location")
    owner = terminal.parent
    result = read_json(owner / "result.json")
    child = Path(result["child_receipt"]["path"]).resolve(strict=True)
    check(child.parent == ROOT / "out/run/build-singleflight", "unexpected child receipt")
    inputs = [("terminal.json", terminal), ("publication.json", owner / "publication.json"),
              ("result.json", owner / "result.json"), ("flight.json", child)]
    if desktop:
        inputs.append(("outcome.json", work / "boot/logs/qemu-run-outcome.json"))
    for name, src in inputs:
        regular(src)
        check(src.stat().st_mtime_ns >= started, "stale " + name)
        with src.open("rb") as f, (work / name).open("xb") as out:
            shutil.copyfileobj(f, out)
        check(file_sha(src) == file_sha(work / name), "changed " + name)


def private_image(work):
    """Only the three bounded projection steps have a build directory."""
    valid_step = (work.parent.name in ("step-0", "step-1", "step-2")
                  and work.name in ("measure", "propose", "certify", "rebuild"))
    check(valid_step or work.name == "baseline", "invalid independent build location")
    root = work.parent.parent if valid_step else work.parent
    check(ROOT / "out/review" in root.parents and work.resolve() == work, "invalid private trial")
    path = root / "scratch/images/uefi-aarch64.bin"
    check(path.resolve() == path, "linked image path")
    return path


def broker(work, disk, *, private=False):
    return _bound_broker(work, disk, INPUTS, private=private)


def rebuild_broker(work, disk):
    """A development rebuild must not reuse the existing firmware."""
    return _bound_broker(work, disk, [flag for flag in INPUTS if flag != "--no-build"], private=True)


def command_receipt(work):
    """Read the four associated broker records, returning both generation and command."""
    terminal = read_json(work / "terminal.json")
    publication = read_json(work / "publication.json")
    result = read_json(work / "result.json")
    child = read_json(work / "flight.json")
    for row in (terminal, publication, result, child):
        check(row["acceptance_eligible"] is False and row["release_proof"] is False,
              "wrong broker boundary")
    # PublicationV2 is provisional by construction. Only TerminalV2 can
    # mark this exact owner's generation and execution complete.
    check(publication["contract"] == "BuildFlightBrokerPublicationV2"
          and publication["role"] == "provisional" and publication["complete"] is False
          and result["publication_complete"] is False
          and terminal["contract"] == "BuildFlightBrokerTerminalV2"
          and terminal["role"] == "owner" and terminal["lease_epoch"] == publication["lease_epoch"]
          and terminal["owner_nonce"] == publication["owner_nonce"], "wrong broker publication")
    check(terminal["schema"] == "kagiroi.build_flight_broker.terminal.v2"
          and terminal["complete"] is True
          and terminal["verdict"]["status"] == "done" and terminal["verdict"]["blocked"] is False
          and terminal["verdict"]["exit_code"] == 0, "incomplete boot terminal")
    action = result["action_identity"]
    check(action["execution_class"] == "authority-free-local-diagnostic"
          and action["digest"] == terminal["action_id"] == publication["action_id"],
          "unbound broker action")
    for key in ("publication", "result"):
        value = "sha256:" + file_sha(work / (key + ".json"))
        check(terminal["owner_artifacts"][key + "_digest"] == value, "wrong terminal digest")
    check(publication["result_digest"] == terminal["owner_artifacts"]["result_digest"]
          and result["child_receipt"]["verified"] is True
          and result["child_receipt"]["digest"] == file_sha(work / "flight.json"), "wrong child digest")
    generation = result["source_generation"]
    check(generation["unchanged"] is True and generation["stable"] is True
          and generation["before"] == generation["after"] == publication["source_generation"]
          == terminal["source_generation"], "unstable boot source")
    check(result["schema"] == "kagiroi.build_flight_broker.v1"
          and child["schema"] == "kagiroi.build_singleflight.v1"
          and result["status"] == child["status"] == "done"
          and result["blocked"] is False and child["blocked"] is False
          and result["execution"]["exit_code"] == child["exit_code"] == 0
          and child["timed_out"] is False, "failed boot action")
    cmd = result["command"]
    equal(cmd, child["command"], "boot command mismatch")
    return generation["after"], cmd


def _bound_broker(work, disk, inputs, *, private):
    generation, cmd = command_receipt(work)
    check(len(cmd) == len(FLAGS) + len(inputs) + 2
          and re.fullmatch(r"--qemu-extra=unix:/[^,\n]+/qmp\.sock,server=on,wait=off", cmd[len(FLAGS)])
          and cmd == [*FLAGS, cmd[len(FLAGS)], *inputs, str(disk)], "unexpected guest configuration")
    run_metadata(read_json(work / "boot/logs/run-meta.json"), disk,
                 cmd[len(FLAGS)].removeprefix("--qemu-extra="), read_json(work / "begin.json")["started"],
                 kernel=str(private_image(work)) if private else "out/images/uefi-aarch64.bin")
    return generation


def run_metadata(meta, disk, qmp, started, *, kernel="out/images/uefi-aarch64.bin"):
    """Bind the structured QEMU launch record to this broker's unique arguments."""
    stamp = meta["ts_unix_ms"]
    check(type(started) is int and type(stamp) is int and stamp >= started // 1_000_000
          and meta["arch"] == "Aarch64" and meta["run_id"] == f"Aarch64-{stamp}"
          and meta["boot_id"] == "boot-" + meta["run_id"]
          and meta["serial_log"] == str(disk.parent / "boot/logs/serial.log"), "wrong boot identity")
    args = meta["qemu_args"]
    for option, value in (("-qmp", qmp), ("-drive", "if=none,id=desktop-disk,format=raw,file=" + str(disk)),
                          ("-kernel", kernel), ("-nic", "none"),
                          ("-accel", "hvf"), ("-smp", "4"), ("-m", "2048"), ("-cpu", "host")):
        check(args.count(option) == 1 and args[args.index(option)+1] == value, "wrong " + option)
    check(not set(args).intersection(("-net", "-netdev", "-blockdev", "-hda", "-hdb", "-cdrom")),
          "unexpected device")


def hardware(work):
    machine = read_json(work / "boot/machine.json")
    index = read_json(work / "boot/index.json")
    outcome = read_json(work / "outcome.json")
    check(file_sha(work / "boot/logs/qemu-run-outcome.json") == file_sha(work / "outcome.json"),
          "changed run-local QEMU outcome")
    check(index["schema"] == "kagiroi.dawn_recording.v1" and index["role"] == "development_diagnostic"
          and index["release_proof"] is False and index["acceptance_eligible"] is False
          and index["renderer_requested"] == "cpu" and not index["frames"], "unexpected capture")
    check(machine["arch"] == "arm64" and machine["accel"] == "hvf" and machine["cpu"] == "host"
          and machine["vcpus"] == 4 and machine["memory"] == "2048"
          and re.fullmatch("[0-9a-f]{64}", machine["qemu_sha256"]), "wrong guest")
    check(type(outcome["exit_status"]) is int and outcome["exit_status"] == 0
          and outcome["timed_out"] is False and outcome["unavailable_reason"] is None
          and 0 < outcome["duration_secs"] < 2100, "incomplete QEMU outcome")
    return experiment.identity(machine)


def check_seal(work, cfg):
    seal = {"trial": experiment.identity(cfg), "disk": witness(work)}
    equal(read_json(work / "sealed.json"), seal, "changed disk")
    return seal


class Complete:
    """Read-only observation of the guest footer in the writable partition."""
    def __init__(self, work, run):
        self.work = work
        self.run = run
        self.last = 0

    def __call__(self):
        now = time.monotonic()
        if now - self.last < 2:
            return False
        self.last = now
        raw = read_home(self.work)
        if b'{"end":' not in raw:
            return False
        try:
            return bool(journal.recover(raw, self.run))
        except ValueError:
            return False


def record(work, cfg, *, private=False):
    disk = work / "disk.img"
    return {**DIAGNOSTIC, **check_seal(work, cfg), "machine": hardware(work),
            "disk_path": str(disk), "generation": broker(work, disk, private=private),
            "inputs": {key: file_sha(work / key) for key in EVIDENCE},
            "image": cfg["boot_image"], "home": file_sha(disk)}


def launch(work, frozen):
    cfg, _, _ = pack.files(work, bundle.boot_digest(), frozen)
    check(journal.MAGIC not in read_home(work), "previously used volume")
    return run_disk(work, cfg, frozen=frozen)


def preflight(frozen):
    """Do not expose a held-out workload to an already changed checkout."""
    result = subprocess.check_output([str(ROOT / "out/broker/bin/kagiroi-broker"),
                                      "--print-source-generation"], cwd=ROOT,
                                     stdin=subprocess.DEVNULL, timeout=120)
    value = json.loads(result)
    digest = value.get("digest") if isinstance(value, dict) else None
    check(isinstance(digest, str) and re.fullmatch("sha256:[0-9a-f]{64}", digest),
          "malformed source generation")
    generation = digest.removeprefix("sha256:")
    if frozen is not None:
        check(generation == frozen["generation"], "source changed before evaluation")
    return generation


def run_disk(work, cfg, *, frozen, prior=None, private=False, observe=None, screen=False):
    sys.path.insert(0, str(ROOT / "scripts"))
    import kagiroi_dawn_record as dawn
    work = work.resolve(strict=True)
    if screen or observe is not None:
        check(not private and callable(observe) and frozen is None and cfg.get("role") == "guest_view"
              and type(screen) is bool and cfg.get("screen") is screen and prior is not None,
              "observer only allowed for a dedicated diagnostic")
        equal(read_json(work / "input.json"), pack.keyboard(), "unexpected observer input")
    if private:
        check(cfg.get("role") in ("propose", "certify", "measure") and frozen is not None,
              "unexpected independent image consumer")
    location = private_image(work) if private else None
    image = bundle.boot_digest(location)
    check(image == cfg["boot_image"], "boot image changed before execution")
    seal = check_seal(work, cfg)
    generation = preflight(frozen)
    start = time.time_ns()
    if prior is not None:
        check(file_sha(work / "disk.img") == prior, "different initial disk")
    write_json(work / "begin.json", {**DIAGNOSTIC, **seal, "image": image, "started": start,
                                     "prior": prior, "generation": generation})
    ready = Complete(work, cfg["run"])

    def complete():
        done = ready()
        if observe is not None and not screen:
            observe(done, None)
        return done

    rc = dawn.main(["record", "--input-only", "--headless", "--renderer", "cpu", "--shared-guest-slot",
                    "--no-build", "--desktop-disk", str(work / "disk.img"), "--out", str(work / "boot"),
                    "--script", str(work / "input.json"), "--timeout-secs", "2100"],
                   measurement_ready=complete, **({"measurement_frame": observe} if screen else {}),
                   **({"build_scratch": location.parent.parent} if private else {}))
    check(rc == 0, "desktop diagnostic failed")
    copy_broker_records(work, start)
    check(bundle.boot_digest(location) == image, "boot image changed during execution")
    end = record(work, cfg, private=private)
    check(end["generation"] == generation, "source changed after preflight")
    write_json(work / "end.json", {**end, "begin": file_sha(work / "begin.json")})
    return end


def verify(work, cfg, *, prior=None, private=False):
    end = read_json(work / "end.json")
    begin = read_json(work / "begin.json")
    equal(begin, {**DIAGNOSTIC, **read_json(work / "sealed.json"), "image": cfg["boot_image"],
                  "started": begin["started"], "prior": prior, "generation": end["generation"]}, "invalid starting state")
    equal(end, {**record(work, cfg, private=private), "begin": file_sha(work / "begin.json")}, "wrong final state")
    return end
