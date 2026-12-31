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
from contextlib import ExitStack
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import stat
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


def observe(repo, *, proposal=False):
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import kagiroi_dev_cycle as cycle
    secret = cycle.secret_env_names(repo)
    if secret:
        without = " ".join("-u " + name for name in secret)
        if proposal:
            raise LedgerError(f"rerun the same owner proposal with env {without}")
        raise LedgerError(f"the broker does not start with secret-looking variables ({', '.join(secret)}). "
                          f"Run env {without} python3 -I -S scripts/kagiroi_kernel_ledger.py")
    command = OBSERVE
    if proposal:
        generation = cycle.source(repo)
        # Do not change Cargo inputs or share an action with the editor,
        # whose cached report is deliberately not used for this proposal.
        command = [*OBSERVE[:2], "--locked", "--offline", *OBSERVE[2:]]
    run = subprocess.run([BROKER, "--scope", "kernel-inventory-observation", "--execution-class",
                          "authority-free-local-diagnostic", "--timeout-secs", "1800", "--", *command],
                         cwd=repo, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    if run.returncode:
        sys.stderr.write(run.stdout)
        raise LedgerError("the kernel's sources could not be read; the reason is above")
    report = found_report(run.stdout)
    if proposal:
        # The ordinary editor can reuse its writable local cache. An owner
        # proposal must use the observation returned by this broker run.
        if (report is None or report["broker_context"]["source_generation"] != generation
                or cycle.source(repo) != generation):
            raise LedgerError("no fresh observation of the reviewed source generation")
        return report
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


# A proposal is prepared in an owner-controlled checkout, never in the
# resident worker. Keep the whole reviewed diff, including its Git file ids.
DIFF = ["diff", "--unified=3", "--full-index", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames", "HEAD", "--"]
BUDGETS = LEDGER.with_name("release_budgets.yaml")
COLLECTOR = Path("xtask/src/cmd/boundary_policy.rs")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def candidate(repo, base, digest):
    """No staged layer, new sources, aliases or changes to the evaluator."""
    # With no context git apply can silently move a middle insertion to EOF.
    # GIT_DIFF_OPTS even overrides the explicit context length in DIFF.
    if "GIT_DIFF_OPTS" in os.environ:
        raise LedgerError("unset GIT_DIFF_OPTS before reviewing the diff")
    if not (repo / ".git").is_dir() or (repo / ".git").is_symlink() or any(
            name in os.environ for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR")):
        raise LedgerError("prepare the candidate in an independent checkout")

    def git(*args, data=None):
        return subprocess.check_output(["git", "--no-optional-locks", "--no-replace-objects", *args],
                                       input=data, cwd=repo)

    if git("rev-parse", "--verify", "HEAD^{commit}").decode().strip() != base:
        raise LedgerError("--base must be the full id of this checkout's HEAD")
    status = git("status", "--porcelain=v1", "-z", "--ignore-submodules=none",
                 "--untracked-files=all").decode().split("\0")[:-1]
    if not status or not all(re.fullmatch(r" M kernel/src/(?:[\w-]+/)*[\w-]+\.rs", row, re.ASCII)
                             for row in status):
        raise LedgerError("only unstaged edits to existing kernel/src Rust files are supported")
    if git("ls-files", "--others", "-z", "--", "kernel/src"):
        raise LedgerError("untracked kernel source")
    patch = git(*DIFF)
    if not patch or sha(patch) != digest:
        raise LedgerError("the Git diff does not match --diff-sha256")
    paths = {row[3:] for row in status}
    if git("diff", "--cached", "--name-only", "-z", "HEAD", "--"):
        raise LedgerError("the index must match the base commit")
    # Do not rely on status alone. Check actual bytes even for a cached stat,
    # filters and a checkout on a case-insensitive volume. Git computes blob
    # ids without writing objects and without applying any clean filters.
    files, entries = {}, {}
    for row in git("ls-files", "--stage", "-v", "-z").decode().split("\0")[:-1]:
        fields, name = row.split("\t", 1)
        flag, mode, oid, stage = fields.split()
        p = repo / name
        st = p.lstat()
        if (flag != "H" or stage != "0" or mode not in ("100644", "100755")
                or not stat.S_ISREG(st.st_mode) or st.st_nlink != 1
                or bool(st.st_mode & 0o111) != (mode == "100755")
                or p.resolve() != p or any(c in name for c in '\r\n"')):
            raise LedgerError(f"unsupported file, index flag or alias: {name}")
        if p.parent not in entries:
            entries[p.parent] = set(os.listdir(p.parent))
        if p.name not in entries[p.parent]:
            raise LedgerError(f"file name does not match the index exactly: {name}")
        files[name] = oid
    actual = git("hash-object", "--no-filters", "--stdin-paths", data=("\n".join(files) + "\n").encode())
    blobs = dict(zip(files, actual.decode().splitlines()))
    if len(files) != len(blobs):
        raise LedgerError("missing Git blob ids")
    if {name for name in files if blobs[name] != files[name]} != paths:
        raise LedgerError("worktree bytes do not match the paths of the reviewed diff")
    budgets = (repo / BUDGETS).read_text()
    changed = {}
    for name in sorted(paths):
        raw = (repo / name).read_bytes()
        header = (f"diff --git a/{name} b/{name}\nindex {files[name]}..{blobs[name]} 100644\n"
                  f"--- a/{name}\n+++ b/{name}\n").encode()
        if name in budgets:
            raise LedgerError(f"check ownership by hand (path in {BUDGETS}, including comments): {name}")
        if header not in patch or b"\0" in raw or b"\r" in raw:
            raise LedgerError(f"check nonstandard source by hand: {name}")
        changed[name] = sha(raw)
    before = (repo / LEDGER).read_text()
    if before != with_file_digests(before, repo):
        raise LedgerError("the baseline file digests require separate review")
    return patch, changed, before


def one_digest(repo, before, changed, report):
    """Use exactly the rows of the usual comparison, with no policy recording."""
    if (report["schema"] != SCHEMA or report["role"] != "diagnostic_candidate"
            or any(report[key] is not False for key in
                   ("acceptance_eligible", "release_proof", "direct_merge", "baseline_written"))
            or not re.fullmatch(r"sha256:[0-9a-f]{64}", report["broker_context"]["action_id"])
            or report["collection_complete"] is not True
            or report["macro"]["inventory_error"] is not None
            or report["backflow"]["inventory_error"] is not None
            or report["source_edge_inventory"]["matches"] is not True
            or report["inventory"] != {"path": str(LEDGER), "digest": sha(before.encode())}):
        raise LedgerError("the inventory is incomplete or other rows require separate review")
    collector = report["collector"]
    if (collector["path"] != str(COLLECTOR) or collector["compiled_digest"] != collector["digest"]
            or collector["digest"] != sha((repo / COLLECTOR).read_bytes())):
        raise LedgerError("the collector differs from the base checkout")
    observed = {r["owner"]: r["digest"] for r in report["source_records"]}
    if len(observed) != len(report["source_records"]) or not changed.items() <= observed.items():
        raise LedgerError("the observation does not cover these candidate sources")
    old, new = (report["raw_inventory"][k] for k in ("expected", "actual"))
    after, decide = updated(before, report)
    row = f"expanded_source_set|exact_raw_v2|{old}\n"
    if (decide or old == new or not all(re.fullmatch(r"[a-f0-9]{64}", h) for h in (old, new))
            or before.count(row) != 1 or after != before.replace(row, row.replace(old, new))):
        raise LedgerError("only a single expanded_source_set digest change can be proposed")
    return after


def owner_proposal(repo, output, base, digest):
    if not re.fullmatch(r"out/review/[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}", output):
        raise LedgerError("choose a new directory under out/review")
    if (repo / output).resolve() != repo / output or (repo / output).exists():
        raise LedgerError("the output must be new and not a link")
    patch, changed, before = candidate(repo, base, digest)
    report = observe(repo, proposal=True)
    after = one_digest(repo, before, changed, report)
    if candidate(repo, base, digest) != (patch, changed, before):
        raise LedgerError("the candidate changed during inventory collection")
    ledger_patch = difflib.unified_diff(before.splitlines(True), after.splitlines(True),
                                        fromfile=f"a/{LEDGER}", tofile=f"b/{LEDGER}")
    combined = patch + (f"diff --git a/{LEDGER} b/{LEDGER}\n" + "".join(ledger_patch)).encode()
    record = {"schema": "kagiroi.kernel_ledger_proposal.v1", "role": "diagnostic_candidate",
              "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
              "baseline_written": False, "owner_review_required": True, "base": base,
              "broker_context": report["broker_context"], "collector": report["collector"],
              "source_sha256": changed, "source_diff_sha256": digest, "proposal_sha256": sha(combined),
              "ledger": str(LEDGER), "before_sha256": sha(before.encode()), "after_sha256": sha(after.encode())}
    # Open descendants relative to the checkout. Do not follow a replacement
    # link in out/ or review/, even if collection took a long time.
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    with ExitStack() as stack:
        parent = os.open(repo, flags)
        stack.callback(os.close, parent)
        parts = Path(output).parts
        for i, name in enumerate(parts):
            if i == len(parts) - 1:
                os.mkdir(name, mode=0o700, dir_fd=parent)
            parent = os.open(name, flags, dir_fd=parent)
            stack.callback(os.close, parent)

        def write(name, data):
            fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=parent)
            with os.fdopen(fd, "wb") as stream:
                stream.write(data)

        write("record.json", (json.dumps(record, indent=2) + "\n").encode())
        write("proposal.partial", combined)
        os.rename("proposal.partial", "proposal.diff", src_dir_fd=parent, dst_dir_fd=parent)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="only say whether the ledger is up to date")
    parser.add_argument("--owner-proposal", metavar="out/review/NAME",
                        help="prepare a combined diff for manual review in an independent checkout")
    parser.add_argument("--base", help="full commit id reviewed by the owner")
    parser.add_argument("--diff-sha256", help="SHA-256 of the reviewed Git diff (see CONTRIBUTING.md)")
    arguments = parser.parse_args()
    if arguments.owner_proposal is not None:
        if arguments.check or not arguments.base or not arguments.diff_sha256:
            parser.error("--owner-proposal requires --base and --diff-sha256 and cannot use --check")
        try:
            owner_proposal(ROOT, arguments.owner_proposal, arguments.base, arguments.diff_sha256)
        except (ValueError, OSError, subprocess.CalledProcessError, KeyError, TypeError) as error:
            print(f"kernel ledger proposal: {error}", file=sys.stderr)
            return 1
        print(f"Read {arguments.owner_proposal}/proposal.diff in full before applying to a clean base.")
        print("This proposal requires a new review and the normal integration checks.")
        return 0
    if arguments.base is not None or arguments.diff_sha256 is not None:
        parser.error("--base and --diff-sha256 require --owner-proposal")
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
