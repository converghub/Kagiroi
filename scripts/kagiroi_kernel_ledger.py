#!/usr/bin/env python3
"""Bring the kernel ledger up to date after a change under kernel/.

The boundary-policy check compares the kernel's sources, macros and Linux
policy callers with the rows of kernel_linux_policy_backflow_counts.txt, so
that a pull request shows what a kernel change adds. This command writes the
rows that only repeat the sources. A row that allows something (a new caller
of Linux policy, a macro of another crate, what a local macro expands to) is
left alone and named, for a person to decide and write.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
BROKER = "out/broker/bin/kagiroi-broker"
LEDGER = Path("xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt")
# The broker answers a repeated request for the same sources without running
# it again, and then prints no report. The last one is kept here.
REPORT = Path("out/review/kernel-ledger/report.json")
OBSERVE = ["cargo", "test", "--package", "xtask", "--bin", "xtask",
           "kernel_boundary_v2_current_inventory_observation", "--", "--ignored", "--nocapture"]
SCHEMA = "KernelBoundaryInventoryObservationV2"


class LedgerError(ValueError):
    pass


def with_file_digests(text, repo):
    """The rows that hold the SHA-256 of a file the kernel is built from."""
    position = {"cargo_authority": 2, "generated_transform": 3}
    lines = text.splitlines(keepends=True)
    for index, line in enumerate(lines):
        fields = line.rstrip("\n").split("|")
        at = position.get(fields[0])
        if at is not None:
            fields[at] = hashlib.sha256((repo / fields[1]).read_bytes()).hexdigest()
            lines[index] = "|".join(fields) + "\n"
    return "".join(lines)


def replaced(lines, kind, named_by, wanted):
    """Make the rows of `kind` exactly `wanted`. Rows that stay keep their
    place and the notes around them. A new row takes the place of a removed
    one with the same name (its first `named_by` fields after the kind), or
    follows the last row of its kind."""
    def name(row):
        return row.split("|")[1:1 + named_by]

    have = [line.rstrip("\n") for line in lines if line.split("|", 1)[0] == kind]
    new = [row for row in dict.fromkeys(wanted) if row not in have]
    gone = set(have) - set(wanted)
    out, after = [], len(lines)
    for line in lines:
        row = line.rstrip("\n")
        if row in gone:
            same = next((n for n in new if name(n) == name(row)), None)
            if same is not None:
                new.remove(same)
                out.append(same + "\n")
            after = len(out)
        else:
            out.append(line)
            if row in have:
                after = len(out)
    out[after:after] = [row + "\n" for row in new]
    return out


def updated(text, report):
    """The ledger with the report's rows, and what a person has to decide."""
    lines = text.splitlines(keepends=True)
    decide = []

    lines = replaced(lines, "expanded_source_set", 1,
                     ["expanded_source_set|exact_raw_v2|" + report["raw_inventory"]["actual"]])
    lines = replaced(lines, "source_edge", 2,
                     ["|".join(["source_edge", *edge]) for edge in report["source_edge_inventory"]["actual"]])

    macro = report["macro"]
    if macro["complete"]:
        sections = macro["sections"]
        lines = replaced(lines, "local_definition", 2,
                         ["|".join(["local_definition", *key, str(count)])
                          for key, count in sections["local_definition_semantics"]["actual"]])
        lines = replaced(lines, "local_invocation", 2,
                         ["|".join(["local_invocation", *key, "exact_normalized_args", str(count)])
                          for key, count in sections["local_invocation_semantics"]["actual"]])
        edges = [(edge["category"], edge["comparison"]["actual"]) for edge in macro["edges"]]
        lines = replaced(lines, "actual_edge", 1,
                         [f"actual_edge|{name}|{edge['count']}|{edge['digest']}" for name, edge in edges if edge])
        for name, what in [("local_forwarding", "what a local macro expands to"),
                           ("external_imports", "an imported macro of another crate"),
                           ("external_invocations", "a use of a macro of another crate"),
                           ("external_qualified_invocations", "a use of a macro of another crate by its path")]:
            section = sections[name]
            for sign, rows, other in [("-", section["expected"], section["actual"]),
                                      ("+", section["actual"], section["expected"])]:
                decide += [f"{what}: {sign} {json.dumps(row)}" for row in rows if row not in other]
    else:
        decide.append("the kernel's macros: " + macro["error"])

    backflow = report["backflow"]
    if backflow["complete"]:
        contracts = {row["owner"]: row for row in backflow["expected"]}
        rows = []
        for found in backflow["actual"]:
            contract = contracts.pop(found["owner"], None)
            if contract is None or contract["count"] != found["count"]:
                before = 0 if contract is None else contract["count"]
                decide.append(f"callers of Linux policy in {found['owner']}: {before} -> {found['count']}")
            if contract is not None:
                rows.append("|".join(["backflow", found["owner"], contract["origin"], contract["item"],
                                      found["raw_digest"], found["normalized_digest"],
                                      contract["enforcement"], str(contract["count"])]))
        for owner, contract in contracts.items():
            decide.append(f"{owner} has no caller of Linux policy to count any more")
            rows.append("|".join(["backflow", owner, contract["origin"], contract["item"],
                                  contract["raw_digest"], contract["normalized_digest"],
                                  contract["enforcement"], str(contract["count"])]))
        lines = replaced(lines, "backflow", 1, rows)
    else:
        decide.append("callers of Linux policy: " + backflow["error"])
    return "".join(lines), decide


def found_report(output):
    for line in output.splitlines():
        if line.startswith("{"):
            try:
                record = json.loads(line)
            except ValueError:
                continue
            if record.get("schema") == SCHEMA:
                return record
    return None


def observe(repo):
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import kagiroi_dev_cycle as cycle
    secret = cycle.secret_env_names(repo)
    if secret:
        without = " ".join("-u " + name for name in secret)
        raise LedgerError(f"the broker does not start with secret-looking variables ({', '.join(secret)}). "
                          f"Run env {without} python3 -I -S scripts/kagiroi_kernel_ledger.py")
    run = subprocess.run([BROKER, "--scope", "kernel-inventory-observation", "--execution-class",
                          "authority-free-local-diagnostic", "--timeout-secs", "1800", "--", *OBSERVE],
                         cwd=repo, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    if run.returncode:
        sys.stderr.write(run.stdout)
        raise LedgerError("the kernel's sources could not be read; the reason is above")
    report = found_report(run.stdout)
    if report is not None:
        (repo / REPORT).parent.mkdir(parents=True, exist_ok=True)
        (repo / REPORT).write_text(json.dumps(report) + "\n")
        return report
    generation = json.loads(subprocess.check_output([BROKER, "--print-source-generation"], cwd=repo))["digest"]
    try:
        report = json.loads((repo / REPORT).read_text())
    except (OSError, ValueError):
        report = {"broker_context": {"source_generation": None}}
    if report["broker_context"]["source_generation"] != generation:
        raise LedgerError("the broker kept no report for these sources; change a kernel file and run this again")
    return report


def update(repo, *, check=False):
    ledger = repo / LEDGER
    before = ledger.read_text()
    # The report reads the ledger too, and stops at a stale file digest.
    prepared = with_file_digests(before, repo)
    try:
        if prepared != before:
            ledger.write_text(prepared)
        after, decide = updated(prepared, observe(repo))
    except BaseException:
        ledger.write_text(before)
        raise
    ledger.write_text(before if check else after)
    changed = sorted({line.split("|", 1)[0] for line in set(after.splitlines()) ^ set(before.splitlines())})
    return changed, decide


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="only say whether the ledger is up to date")
    arguments = parser.parse_args()
    try:
        changed, decide = update(ROOT, check=arguments.check)
    except (LedgerError, OSError, subprocess.CalledProcessError) as error:
        print(f"kernel ledger: {error}", file=sys.stderr)
        return 1
    if not changed:
        print("kernel ledger: already up to date")
    elif arguments.check:
        print("kernel ledger: these rows are out of date: " + ", ".join(changed))
    else:
        print(f"kernel ledger: wrote {', '.join(changed)} in {LEDGER}")
        print("Read the difference and say in the commit why it changed.")
    if "cargo_authority" in changed:
        print("Cargo inputs changed as well: python3 -I -S scripts/kagiroi_dev_cycle.py repin")
    if decide:
        print("A person has to decide these and write their rows:", file=sys.stderr)
        for item in decide:
            print("  " + item, file=sys.stderr)
    return 1 if decide or (arguments.check and changed) else 0


if __name__ == "__main__":
    sys.exit(main())
