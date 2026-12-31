"""Offline Linux reference and Kagiroi replay for the source improvement loop."""

import json
from pathlib import Path
import re
import secrets
import shutil
import time

import bundle
import journal
from probe import digest, encode
from evolution import admission, formal, linux, pack, projection_cases as cases
from evolution import projection_proof, session, synthesis, wire
from evolution.image import (DIAGNOSTIC, check, equal, file_sha, read_home, read_json,
                             witness, write_json)

HERE = Path(__file__).resolve().parent
BASE = {"guest.py": HERE / "projection_guest.py", "journal.py": bundle.HERE / "journal.py",
        "probe.py": bundle.HERE / "probe.py", "evolution/wire.py": HERE / "wire.py",
        "evolution/projection_cases.py": HERE / "projection_cases.py"}
TRAIN = {"evolution/" + name: HERE / name for name in ("synthesis.py", "projection_proof.py")}
TEST = {"evolution/projection_held.py": HERE / "projection_held.py"}
PROVE = {"evolution/" + name: HERE / name for name in (
    "admission.py", "policy.py", "Projection.lean.in", "lean_files.json")}
PROVE.update({name: bundle.HERE / name for name in ("elf.py", "resolve.py")})
PROVE.update(TRAIN)


def implementation():
    """Seal the fixed experiment, including the host driver and trusted Rust adapter."""
    sources = {**BASE, **PROVE, **TEST, "derive.py": bundle.HERE / "derive.py"}
    for name in ("projection_run.py", "rebuild.py", "source_update.py"):
        sources["evolution/" + name] = HERE / name
    for name in ("lib.rs", "descriptor.rs", "image/descriptor.rs", "image/direct.rs", "projection.rs"):
        path = "libraryOS/linux_libos/src/" + name
        sources[path] = bundle.ROOT / path
    for name in ("dawn_archive.py", "kagiroi_dev_cycle.py", "kagiroi_update.py"):
        path = "scripts/" + name
        sources[path] = bundle.ROOT / path
    return digest(encode({"runtime": pack.implementation(),
                          "files": {name: file_sha(src) for name, src in sources.items()}}))


def config(role, run, image, parent=None, reference=None, *, proposal=None):
    check(role in ("reference", "measure", "propose", "certify") and re.fullmatch("[a-f0-9]{64}", run),
          "invalid experiment")
    data = {"role": role, "run": run}
    if role != "reference":
        check(re.fullmatch("[a-f0-9]{64}", image), "no image")
        data["boot_image"] = image
    if role == "propose":
        synthesis.parse(parent)
        cases.schedule(reference, True)
        data.update(parent=parent, reference=reference)
    if role == "certify":
        projection_proof.statement(proposal)
        data["proposal"] = proposal
    return data


def payload(work, cfg, *, create, tools=None):
    """Exact file allowlist. A measurement gets no answers or candidate code."""
    dest = work / "payload"
    sources = dict(BASE)
    certify = cfg["role"] == "certify"
    sources.update({"measure": TEST, "reference": TEST, "propose": TRAIN, "certify": PROVE}[cfg["role"]])
    if create:
        dest.mkdir(parents=True, mode=0o700)
        (dest / "evolution").mkdir()
        for name, source in sources.items():
            shutil.copyfile(source, dest / name)
        (dest / "guest.py").chmod(0o755)
        write_json(dest / "trial.json", cfg)
        if certify:
            pack.stage_tools(tools, dest / "proof")
    entries = {name: file_sha(src) for name, src in sources.items()}
    entries["trial.json"] = digest(encode(cfg))
    if certify:
        admission.check_tools(dest / "proof")
        entries.update({"proof/" + k: sha for k, sha in admission.inventory()["files"].items()})
    check(dest.is_dir() and not dest.is_symlink(), "linked payload")
    actual = {}
    for path in dest.rglob("*"):
        check(not path.is_symlink(), "linked payload")
        actual[path.relative_to(dest).as_posix()] = None if path.is_dir() else file_sha(path)
    directories = {p.as_posix(): None for name in entries for p in Path(name).parents if p != Path(".")}
    equal(actual, {**entries, **directories}, "probe payload changed")


def reference_rows(lines, run):
    records = []
    for line in lines:
        check(line.startswith("KPR1 "), "unexpected reference line")
        record = json.loads(line[5:])
        check(type(record) is dict and encode(record) == line[5:].encode("ascii"),
              "noncanonical reference")
        records.append(record)
    index = 0
    repeats = []
    for n in range(2):
        rows = {}
        for label in ("calibration", "held", "controls"):
            count = 1 if label == "controls" else len(list(cases.inputs(label == "calibration")))
            group = records[index:index + count]
            check(len(group) == count and all(r.keys() == {"sweep", label}
                  and encode(r["sweep"]) == encode(n) for r in group), "short reference")
            rows[label] = group[0][label] if label == "controls" else [r[label] for r in group]
            index += count
        repeats.append(rows)
    equal(repeats[0], repeats[1], "unstable reference")
    equal(records[index:], [{"finished": run, "measurements": digest(encode(repeats))}],
          "incomplete reference")
    for label in ("calibration", "held"):
        cases.schedule(rows[label], label == "calibration")
        for row in rows[label]:
            synthesis.check_row(row)
            check(row[3] == 0, "unsupported Linux stimulus")
    equal(rows["controls"], {"missing": [-9] * 3, "unknown": -25, "bad_address": -14,
                             "clear": 0, "set": 0, "inherited": 17}, "unexpected Linux controls")
    return repeats[0]


def reference(work, generation, *, cache=None):
    create = cache is not None
    run = secrets.token_hex(32) if create else read_json(work / "payload/trial.json")["run"]
    cfg = config("reference", run, None)
    payload(work, cfg, create=create)
    if create:
        started = time.time_ns()
        linux.boot(work, cache)
        session.copy_command_records(work, started, work / "linux/run.log")
    linux.verify_inputs(work)
    actual, command = session.command_receipt(work)
    equal(actual, generation, "reference from another generation")
    # verify_inputs validates the fixed broker options, kernel, initrd,
    # devices and output path. Also bind the actual command the broker ran.
    equal(command, read_json(work / "linux/argv.json")[8:], "different reference launch")
    rows = reference_rows(linux.lines_from(work), run)
    data = {**DIAGNOSTIC, "run": run, "source": digest(encode(rows)), "generation": generation,
            "terminal": file_sha(work / "terminal.json"),
            "kernel": linux.IMAGE, "inputs": file_sha(work / "linux/inputs.json"),
            "serial": file_sha(work / "linux/serial.log"), "argv": file_sha(work / "linux/argv.json")}
    if create:
        write_json(work / "reference.json", data)
    equal(data, read_json(work / "reference.json"), "changed Linux control")
    return rows


def score(reference, rows, current):
    """All installed effects must match. Pending effects must remain exact refusals."""
    inference = synthesis.infer(reference["calibration"], rows["calibration"], current)
    cases.schedule(rows["held"], False)
    passed = 0
    for actual, expected in zip(rows["held"], reference["held"], strict=True):
        synthesis.check_row(actual)
        group = "bytes" if actual[1] == cases.READ else "mark"
        if current[group] is not None:
            equal(actual, expected, "held observation regressed")
            passed += 1
        else:
            equal(actual, [*expected[:3], -25, [17, cases.SENTINEL, 51], expected[2]],
                  "unexpected change to an untreated request")
    wanted = dict(reference["controls"])
    if current["bytes"] is None:
        wanted["bad_address"] = -25
    if current["mark"] is None:
        wanted.update(clear=-25, set=-25, inherited=18)
    equal(rows["controls"], wanted, "unexpected descriptor side effect")
    return {"calibration": inference["before"], "train_size": inference["total"],
            "held": passed, "held_size": len(rows["held"]),
            "controls": sum(wanted[k] == v for k, v in reference["controls"].items()),
            "control_size": len(wanted)}


def read_sweeps(work, cfg):
    records = list(wire.recover(journal.recover(read_home(work), cfg["run"])))
    learning = cfg["role"] == "propose"
    if any("error" in item or "rejected" in item for item in records):
        raise ValueError("guest rejected experiment, inspect the bound journal")
    check(len(records) == (4 if learning else 3), "unexpected number of guest records")
    passes = []
    for i, entry in enumerate(records[:2]):
        equal(entry.pop("sweep", None), i, "wrong sweep order")
        expected = {"calibration"} if learning else {"calibration", "held", "controls"}
        check(entry.keys() == expected, "wrong guest fields")
        passes.append(entry)
    equal(passes[0], passes[1], "guest observations disagree")
    equal(records[-1], {"finished": cfg["run"], "measurements": digest(encode(passes))},
          "incomplete guest trial")
    return passes[0], records[2] if learning else None


def _boot(work, cfg, generation, *, create, tools=None):
    payload(work, cfg, create=create, tools=tools)
    if create:
        bundle.disk(work, work / "payload", 1000)
        equal(read_json(work / "input.json"), pack.keyboard(), "unexpected input")
        check(journal.MAGIC not in read_home(work), "previously used volume")
        write_json(work / "sealed.json", {"trial": digest(encode(cfg)), "disk": witness(work)})
        initial = file_sha(work / "disk.img")
        session.run_disk(work, cfg, frozen={"generation": generation}, prior=initial, private=True)
    else:
        initial = read_json(work / "begin.json")["prior"]
    check(re.fullmatch("[0-9a-f]{64}", initial), "missing initial disk")
    equal(read_json(work / "input.json"), pack.keyboard(), "unexpected inputs")
    end = session.verify(work, cfg, prior=initial, private=True)
    equal(generation, end["generation"], "unexpected generation")
    return file_sha(work / "end.json")


def certify(work, generation, image, proposal, *, create, tools):
    """Prove only after the proposal is sealed on a separate boot."""
    run = secrets.token_hex(32) if create else read_json(work / "payload/trial.json")["run"]
    cfg = config("certify", run, image, proposal=proposal)
    end = _boot(work, cfg, generation, create=create, tools=tools)
    records = list(wire.recover(journal.recover(read_home(work), run)))
    check(len(records) == 1 and "proof" in records[0], "guest rejected proof")
    receipt = records[0]["proof"]
    equal(records[0], {"proof": receipt, "binding": proposal["binding"], "finished": run},
          "unbound proof receipt")
    proof = projection_proof.statement(proposal)
    check(admission.accepted(proof, receipt, projection=True), "invalid guest proof")
    result = formal.verify(work, generation, [(proposal["binding"], proof, receipt)],
                           run=create, projection=True)
    return {"run": run, "end": end, "proof": result, "binding": proposal["binding"], **DIAGNOSTIC}


def target(work, role, generation, image, parent, ref, *, create):
    """Capture or verify one dedicated boot. The source is not written here."""
    check(role in ("propose", "measure"), "unknown projection role")
    run = secrets.token_hex(32) if create else read_json(work / "payload/trial.json")["run"]
    cfg = config(role, run, image, parent, ref["calibration"])
    end = _boot(work, cfg, generation, create=create)
    rows, candidate = read_sweeps(work, cfg)
    report = {"run": run, "boot_image": image, "generation": generation, "role_name": role,
              "end": end, "measurements": digest(encode(rows)),
              "parent": digest(parent.encode("ascii")), "reference": digest(encode(ref)), **DIAGNOSTIC}
    if candidate is not None:
        # The guest's own control sweeps must match the separate, unassisted
        # boot. Never use its Rust as input to a compiler without regenerating it.
        control = work.parent / "measure"
        observed, _ = read_sweeps(control, read_json(control / "payload/trial.json"))
        equal(rows["calibration"], observed["calibration"], "measurements changed during synthesis")
        proposal = projection_proof.proposal(ref["calibration"], rows["calibration"], parent)
        equal(candidate, {"proposal": proposal}, "different guest program")
        report["proposal"] = proposal
    else:
        report["score"] = score(ref, rows, synthesis.parse(parent))
    if create:
        write_json(work / "report.json", report)
    equal(read_json(work / "report.json"), report, "changed projection receipt")
    return report
