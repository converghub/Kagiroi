"""Bounded edits, immutable requests and cumulative examples. No host I/O."""

import ast
import itertools
import json
import re

from lab_checks import same
from lab_runtime import encoded, fingerprint, require

_SYSTEM = "You are a Python programmer."
_FENCE = chr(96) * 3
MAX_ATTEMPTS = 4
MAX_COMBINATIONS = 12


def strict_loads(data):
    def unique(pairs):
        result = dict(pairs)
        require(len(result) == len(pairs), "duplicate input")
        return result
    value = json.loads(data, object_pairs_hook=unique)
    encoded(value)
    return value


def function(source, name):
    matches = [node for node in ast.parse(source).body
               if isinstance(node, ast.FunctionDef) and node.name == name]
    require(len(matches) == 1, "missing or repeated function")
    fn = matches[0]
    sig = source.split("\n")[fn.lineno - 1].rstrip()
    require(not fn.decorator_list and sig.startswith("def ") and sig.endswith(":")
            and len(sig.encode()) <= 132 and fn.body[0].lineno > fn.lineno,
            "expected an undecorated one-line signature and indented body")
    return fn, sig


def validate(plan):
    require(type(plan) is dict and plan.keys() == {"files", "queue"}
            and len(encoded(plan)) <= 96 * 1024, "invalid plan")
    files, queue = plan["files"], plan["queue"]
    require(type(files) is dict and 1 <= len(files) <= 8
            and type(queue) is list and 1 <= len(queue) <= 8, "invalid queue")
    for path, src in files.items():
        require(type(path) is str and re.fullmatch(r"[a-z][a-z0-9_]{0,47}\.py", path)
                and not path.startswith("test_") and path not in ("test.py", "tests.py")
                and not path.endswith(("_test.py", "_tests.py"))
                and type(src) is str and "\r" not in src
                and 0 < len(src.encode()) <= 8192, "invalid source")
    ids, cases = set(), []
    for job in queue:
        require(type(job) is dict and job.keys() == {"id", "edits", "cases"}
                and type(job["id"]) is str and re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,35}", job["id"])
                and job["id"] not in ids, "invalid or repeated job")
        ids.add(job["id"])
        require(type(job["edits"]) is list and 1 <= len(job["edits"]) <= 4
                and type(job["cases"]) is list and job["cases"], "empty job")
        targets = set()
        for edit in job["edits"]:
            require(type(edit) is dict and edit.keys() == {"file", "function", "request"}
                    and all(type(x) is str for x in edit.values())
                    and 0 < len(edit["request"].strip()) and len(edit["request"].encode()) <= 320
                    and edit["file"] in files, "invalid edit")
            function(files[edit["file"]], edit["function"])
            key = edit["file"], edit["function"]
            require(key not in targets, "duplicate edit")
            targets.add(key)
        for test in job["cases"]:
            require(type(test) is dict and test.keys() == {"file", "function", "args", "expected"}
                    and type(test["file"]) is str and test["file"] in files
                    and type(test["function"]) is str and type(test["args"]) is list, "invalid case")
            fn, _ = function(files[test["file"]], test["function"])
            require(len(test["args"]) == len(fn.args.args), "wrong number of arguments")
            targets.discard((test["file"], test["function"]))
        cases.extend(job["cases"])
        require(not targets and len(cases) <= 64 and len(encoded(cases)) <= 16384,
                "every edit needs coverage within the example budget")


def proposal(source, name, reply):
    """Take one function only. Never execute the model response."""
    old, sig = function(source, name)
    code = reply.strip()
    if _FENCE in code:
        pieces = code.split(_FENCE)
        require(len(pieces) >= 3, "incomplete block")
        lang, _, code = pieces[1].partition("\n")
        require(lang.strip().lower() in ("python", "py", ""), "wrong language")
    code = "\n".join(line.rstrip() for line in code.rstrip().split("\n"))
    # Some code models append usage examples. Only discard literal print(f(...))
    # demonstrations, never a second definition, an import, or a test directive.
    tree = ast.parse(code)
    for stmt in tree.body[1:]:
        require(isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call)
                and isinstance(stmt.value.func, ast.Name) and stmt.value.func.id == "print"
                and not stmt.value.keywords and len(stmt.value.args) == 1,
                "extra statements")
        call = stmt.value.args[0]
        require(isinstance(call, ast.Call) and isinstance(call.func, ast.Name)
                and call.func.id == name and not call.keywords
                and all(isinstance(arg, ast.Constant) for arg in call.args), "unsafe example")
    new, new_sig = function(code, name)
    require(sig == new_sig and new.lineno == 1, "signature changed")
    lines = source.split("\n")
    lines[old.lineno - 1:old.end_lineno] = code.split("\n")[:new.end_lineno]
    updated = "\n".join(lines)
    require(len(updated.encode()) <= 8192, "oversize edit")
    return updated


def feedback(cases, results, edit):
    failed = []
    for case, result in zip(cases, results):
        if not result["ok"]:
            own = all(case[k] == edit[k] for k in ("file", "function"))
            text = (case["function"] + "(" + ", ".join(map(repr, case["args"])) + ")"
                    + " expected " + repr(case["expected"]) + ", got "
                    + (repr(result["actual"]) if result["error"] == "mismatch"
                       else result["error"]))
            failed.append((not own, text[:120]))
    failed.sort(key=lambda pair: pair[0])
    return "\n".join(text for _, text in failed[:2])


def examples(cases, results, edit):
    rows = []
    for c, result in zip(cases, results):
        if all(c[k] == edit[k] for k in ("file", "function")):
            text = c["function"] + "(" + ", ".join(map(repr, c["args"])) + ") = " + repr(c["expected"])
            rows.append((result["ok"], text[:120]))
    failed = [row for ok, row in rows if not ok]
    passed = [row for ok, row in rows if ok]
    return "\n".join(failed[:2] + passed[:1])


def prompts(source, edit, attempt, problem, previous, sample):
    _, sig = function(source, edit["function"])
    request = edit["request"]
    if attempt == 1:
        return ("smol", _SYSTEM, "Implement this Python function. Return only the function.\n"
                + sig + '\n    """' + request + '"""', 128, "")
    tail = ("\nUse exactly this Python signature: " + sig
            + "\nNo imports, no tests. Only output a code block.")
    evidence = "\nThe previous solution failed:\n" + previous[:260] + "\n" + problem[:245]
    if attempt == 2:
        question = request + evidence + "\nCorrect the implementation." + tail
    elif attempt == 3:
        question = "Rewrite from scratch. Failed examples:\n" + problem[:245] + "\n" + request + tail
    else:
        question = ("Solve the following problem in Python.\n" + request
                    + "\nYour function must handle all edge cases.\nExamples:\n" + sample
                    + "\nDo not include any examples, tests, or explanations in your answer.")
    limit = 260 if attempt == MAX_ATTEMPTS else 176
    return "qwen", _SYSTEM, question, limit, _FENCE + "python\n" + sig + "\n"


def result_ok(verdict, cases):
    require(type(verdict) is dict
            and verdict.keys() in ({"passed", "results"}, {"passed", "results", "refusal"})
            and type(verdict["results"]) is list
            and len(verdict["results"]) == len(cases), "missing results")
    for index, row in enumerate(verdict["results"]):
        require(type(row) is dict and row.keys() == {"index", "ok", "actual", "error"}
                and type(row["index"]) is int and row["index"] == index
                and type(row["ok"]) is bool and row["ok"] == (row["error"] is None)
                and (not row["ok"] or same(row["actual"], cases[index]["expected"])),
                "inconsistent result")
    if "refusal" in verdict:
        reason = verdict["refusal"]
        require(type(reason) is str and reason and verdict["passed"] is False
                and all(r["error"] == reason and r["actual"] is None for r in verdict["results"]),
                "invalid refusal")
    require(verdict["passed"] is all(row["ok"] for row in verdict["results"]),
            "inconsistent verdict")
    return verdict["passed"]


def combinations(files, history, checked):
    """Try intact functions from different revisions of this job, newest first.

    Each job has at most four functions with four variants each. The generator
    never contributes new code. Rebuild from the last committed source and
    pass the complete candidate to the same checker, including earlier cases.
    """
    if len(history) < 2 or not all(history.values()):
        return
    options = [list(reversed(alternatives)) for alternatives in history.values()]
    choices = itertools.product(*options)
    for group in sorted(choices, key=lambda items: -sum(version for version, _ in items)):
        versions = [version for version, _ in group]
        if len(set(versions)) < 2:
            continue
        candidate = files.copy()
        try:
            for (path, name), (_, block) in zip(history, group):
                candidate[path] = proposal(candidate[path], name, block)
        except (SyntaxError, ValueError, RecursionError, OverflowError, UnicodeError):
            continue
        if fingerprint(candidate) not in checked:
            yield candidate, versions


def drive(plan, ask, check, emit, checkpoint):
    """Advance the queue only after the whole job, including older cases, passes."""
    validate(plan)
    files = plan["files"].copy()
    cases = []
    for index, job in enumerate(plan["queue"]):
        name = job["id"]
        cases = cases + job["cases"]
        emit("job", id=name, source=fingerprint(files), suite=fingerprint(cases), total=len(cases))

        checked = set()

        def inspect(candidate, attempt):
            checked.add(fingerprint(candidate))
            verdict = check(name, attempt, candidate, cases)
            result_ok(verdict, cases)
            emit("check", id=name, attempt=attempt, source=fingerprint(candidate),
                 suite=fingerprint(cases), **verdict)
            return verdict

        if inspect(files, 0)["passed"]:
            emit("unchanged", id=name)
            checkpoint(index, files)
            continue
        previous, problems, samples = {}, {}, {}
        history = {(e["file"], e["function"]): [] for e in job["edits"]}
        for attempt in range(1, MAX_ATTEMPTS + 1):
            candidate = files.copy()
            rejected = {}
            for edit in job["edits"]:
                path, fn = edit["file"], edit["function"]
                key = path, fn
                prompt = prompts(files[path], edit, attempt,
                                 problems.get(key, ""), previous.get(key, ""), samples.get(key, ""))
                text = prompt[-1] + ask(*prompt)
                previous[key] = text
                try:
                    updated = proposal(candidate[path], fn, text)
                except (SyntaxError, ValueError, RecursionError, OverflowError, UnicodeError):
                    rejected[key] = "Invalid function. Keep the exact signature."
                else:
                    candidate[path] = updated
                    node, _ = function(updated, fn)
                    previous[key] = "\n".join(updated.split("\n")[node.lineno - 1:node.end_lineno])
                    if all(previous[key] != code for _, code in history[key]):
                        history[key].append((attempt, previous[key]))
                emit("edit", id=name, attempt=attempt, file=path, function=fn, model=prompt[0],
                     problem=problems.get(key, ""), accepted=key not in rejected,
                     code=previous[key])
            if rejected:
                problems = rejected
                emit("rejected", id=name, attempt=attempt)
                continue
            verdict = inspect(candidate, attempt)
            if verdict["passed"]:
                break
            samples = {(e["file"], e["function"]): examples(cases, verdict["results"], e)
                       for e in job["edits"]}
            problems = {(e["file"], e["function"]): feedback(cases, verdict["results"], e)
                        for e in job["edits"]}
        else:
            proposals = combinations(files, history, checked)
            for candidate, versions in itertools.islice(proposals, MAX_COMBINATIONS):
                attempt += 1
                emit("combine", id=name, attempt=attempt, versions=versions)
                if inspect(candidate, attempt)["passed"]:
                    break
            else:
                emit("blocked", id=name, source=fingerprint(files))
                return dict(completed=index, passed=False, files=files)
        files = candidate.copy()
        emit("saved", id=name, attempt=attempt, source=fingerprint(files))
        checkpoint(index, files)
    return dict(completed=len(plan["queue"]), passed=True, files=files)
