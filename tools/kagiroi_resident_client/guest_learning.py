"""Two bounded learners for single-argument guards on Rust array iterators.

Examples are [second u64 argument, expected count] with first argument 0.
The reviewer learns a decision tree. The writer searches comparisons over
source constants and sample values. Neither runs the source or edits a file.
"""
import hashlib
import json
import math
import operator
import re

MAX = (1 << 64) - 1
OPS = {"<": operator.lt, ">=": operator.ge, "==": operator.eq,
       "!=": operator.ne, "<=": operator.le, ">": operator.gt}


def _need(condition, reason):
    if not condition:
        raise ValueError(reason)


def _record(value):
    try:
        data = json.dumps(value, sort_keys=True, allow_nan=False)
    except (TypeError, ValueError) as exc:
        raise ValueError("invalid record") from exc
    _need(len(data) <= 2000, "record too large")
    return data


def _inputs(source, spec):
    _need(type(source) is str and 0 < len(source.encode()) <= 32768
          and type(spec) is dict and set(spec) == {"function", "argument", "examples"},
          "unexpected input")
    name, arg, examples = spec["function"], spec["argument"], spec["examples"]
    for word in (name, arg):
        _need(type(word) is str and re.fullmatch("[a-z][a-z0-9_]{0,30}", word),
              "invalid identifier")
    _need(type(examples) is list and 2 <= len(examples) <= 8, "expected 2 to 8 examples")
    for row in examples:
        _need(type(row) is list and len(row) == 2 and type(row[0]) is type(row[1]) is int
              and 0 <= row[0] <= MAX and 0 <= row[1] <= 32768, "invalid example")
    rows = sorted(examples)
    _need(len(dict(rows)) == len(rows), "duplicate example")
    counts = sorted({n for _, n in rows})
    _need(len(counts) == 2 and counts[0] == 0, "need empty and nonempty classes")
    for (x, a), (y, b) in zip(rows, rows[1:]):
        _need(a == b or x + 1 == y, "ambiguous boundary")

    # Only a narrow single-expression shape. Do not try to rewrite arbitrary Rust.
    tests = "#[cfg(test)]\nmod tests {\n    use super::*;"
    _need(source.count(tests) == 1 and source.rstrip().endswith("\n}")
          and "/*" not in source, "unsupported module")
    body, module = source.split(tests)
    _need(module.count("\n}") == 1, "test module must be last")
    signature = (rf"^pub fn {name}\([a-z][a-z0-9_]*: u64, {arg}: u64\) -> impl Iterator<Item = u64> \{{\n"
                 r"    ([A-Z][A-Z0-9_]*)\n        \.into_iter\(\)(?=\n        \.map\()")
    anchor = re.search(signature, body, re.M)
    _need(anchor and len(re.findall(rf"\bfn {name}\b", source)) == 1, "unsupported iterator")
    tail = body[anchor.end():].split("\n}", 1)[0]
    _need(re.fullmatch(r"\n        \.map\((?:move )?\|[a-z][a-z0-9_]*\| "
                       r"[a-zA-Z0-9_ +*<>()%&|^!/\-]+\)", tail), "unsupported iterator chain")
    size = re.findall(rf"^(?:pub )?const {anchor[1]}: \[u64; ([0-9]{{1,5}})\] =", body, re.M)
    _need(size == [str(counts[1])], "unexpected array size")
    symbols = re.findall(r"^(?:pub )?const ([A-Z][A-Z0-9_]{0,30}): u64 = ([0-9]{1,20});$", body, re.M)
    values = {k: int(v) for k, v in symbols}
    _need(len(symbols) == len(values) <= 64 and all(v <= MAX for v in values.values()),
          "invalid constants")
    return rows, anchor[0], values


def _entropy(rows):
    total = len(rows)
    hits = sum(n > 0 for _, n in rows)
    return -sum(n / total * math.log2(n / total) for n in (hits, total - hits) if n)


def _tree(rows):
    """ID3 over numeric cuts. Internal nodes mean x < cut, leaves are labels."""
    if not _entropy(rows):
        return bool(rows[0][1])

    def gain(i):
        weighted = i * _entropy(rows[:i]) + (len(rows) - i) * _entropy(rows[i:])
        return round(_entropy(rows) - weighted / len(rows), 12)

    cut = max(range(1, len(rows)), key=gain)
    return [rows[cut][0], _tree(rows[:cut]), _tree(rows[cut:])]


def _predict(tree, x):
    while type(tree) is list:
        tree = tree[1] if x < tree[0] else tree[2]
    return tree


def _plan(source, spec):
    rows, _, _ = _inputs(source, spec)
    tree = _tree(rows)
    # The unguarded iterator always yields the whole array. Probe a disagreement
    # next to the most informative split first, without dropping any examples.
    probe = min((x for x, _ in rows if not _predict(tree, x)),
                key=lambda x: abs(x - tree[0]))
    name = spec["function"]
    test = name + "_matches_examples"
    _need(test not in source, "test name already used")
    lines = ["", "    #[test]", f"    fn {test}() {{"]
    for x, count in sorted(rows, key=lambda row: row[0] != probe):
        number = "u64::MAX" if x == MAX else str(x)
        lines.append(f"        assert_eq!({name}(0, {number}).count(), {count});")
    addition = "\n".join(lines + ["    }", ""])
    evidence = dict(tree=tree, probe=probe, samples=len(rows),
                    source_sha256=hashlib.sha256(source.encode()).hexdigest())
    result = dict(test=test, addition=addition, evidence=evidence)
    _record(result)
    return result


def plan(source, spec):
    """Reviewer's immutable test proposal for the original source."""
    return _plan(source, spec)


def _synthesize(source, spec):
    rows, before, symbols = _inputs(source, spec)
    terms = dict(symbols)
    terms.update((str(x), x) for x, _ in rows)
    candidates = []
    for rhs, value in terms.items():
        for op, compare in OPS.items():
            if all(compare(x, value) == bool(n) for x, n in rows):
                candidates.append((op, rhs))

    _need(candidates, "no single comparison fits")

    def cost(item):
        op, rhs = item
        # A singleton splits the domain twice. Prefer the single cut when
        # sparse examples also admit an equality rule.
        return (op in ("==", "!="), rhs not in symbols, len(op), len(rhs), rhs, op)

    op, rhs = min(candidates, key=cost)
    predicate = f"{spec['argument']} {op} {rhs}"
    after = before + f"\n        .take_while(move |_| {predicate})"
    _need(source.count(before) == 1 and len(after.splitlines()[-1]) <= 100, "ambiguous edit")
    evidence = dict(searched=len(terms) * len(OPS), consistent=len(candidates),
                    examples_sha256=hashlib.sha256(_record(rows).encode()).hexdigest(),
                    source_sha256=hashlib.sha256(source.encode()).hexdigest())
    result = dict(before=before, after=after, predicate=predicate, evidence=evidence)
    _record(result)
    return result


def repair(source, spec, plan, failed):
    """Writer. The caller verifies the failure receipt before supplying its test name."""
    _need(_record(plan) == _record(_plan(source, spec)) and failed == plan["test"],
          "unrelated failure")
    return _synthesize(source, spec)


def audit(source, spec, plan, repair):
    """Replay provenance, then compare the guard with the tree on the full u64 domain."""
    _need(_record(plan) == _record(_plan(source, spec)), "review changed")
    _need(_record(repair) == _record(_synthesize(source, spec)), "proposal changed")
    rows, _, symbols = _inputs(source, spec)
    _, op, rhs = repair["predicate"].split()
    bound = symbols[rhs] if rhs in symbols else int(rhs)
    # Both classifiers are constant between consecutive cuts. The tree only
    # splits at sample values, and a comparison switches at bound or bound+1.
    cuts = {0, MAX, bound, min(bound + 1, MAX)} | {x for x, _ in rows}
    tree = plan["evidence"]["tree"]
    return all(_predict(tree, x) == OPS[op](x, bound) for x in cuts)
