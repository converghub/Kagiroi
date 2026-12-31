"""A finite grammar for three descriptor queries. Pure guest and replay code.

The caller binds the ordered stimuli, their repeats, the source generation
and the proof. Only a 32-bit affine expression and two bits are learned.
The rendering has no extension point for executable text from observations.
"""

import json

_READ = 0x541B
_MARK = (0x5450, 0x5451)
_COMMANDS = (_READ, *_MARK)
_WORD = 1 << 32
_UNTOUCHED = 0x55CC1234
_HEADER = "// Kagiroi projection v1 "


def _require(condition, reason):
    if not condition:
        raise ValueError(reason)


def _vector(value, count):
    return type(value) is list and len(value) == count


def _unsigned(value, limit):
    return type(value) is int and 0 <= value < limit


def _check_model(model):
    _require(type(model) is dict and model.keys() == {"bytes", "mark"}, "unexpected model")
    coeff, marks = model["bytes"], model["mark"]
    if coeff is not None:
        _require(_vector(coeff, 3) and all(_unsigned(k, _WORD) for k in coeff), "bad coefficients")
    if marks is not None:
        _require(_vector(marks, 2) and all(type(bit) is bool for bit in marks), "bad marks")


def check_row(row):
    _require(_vector(row, 6), "bad observation")
    source, command, start, rc, words, end = row
    _require(type(source) is str and 0 < len(source) <= 64 and source.isprintable(), "bad label")
    _require(type(command) is int and command in _COMMANDS, "unknown request")
    _require(type(rc) is int and rc in (0, -25), "unexpected return value")
    for state in (start, end):
        _require(_vector(state, 4) and all(_unsigned(n, 1 << 64) for n in state[:2])
                 and all(_unsigned(n, 2) for n in state[2:]), "bad descriptor state")
    _require(start[2] != start[3], "alias not distinguishable")
    _require(start[:2] == end[:2] and start[3] == end[3], "changed description or alias")
    _require(_vector(words, 3) and all(_unsigned(n, _WORD) for n in words)
             and words[0] == 17 and words[2] == 51, "bad output guards")
    if rc != 0 or command != _READ:
        _require(words[1] == _UNTOUCHED, "unexpected memory effect")
    if rc != 0 or command not in _MARK:
        _require(start[2] == end[2], "unexpected mark effect")


def _fit(points):
    # Keep the full observations for checking repeated coordinates. The
    # three origin/unit vectors uniquely determine a normalized affine rule.
    values = dict(points)
    _require(values.keys() >= {(0, 0), (1, 0), (0, 1)}, "missing calibration point")
    c = values[0, 0]
    a = (values[1, 0] - c) % _WORD
    b = (values[0, 1] - c) % _WORD
    _require(all((a * x + b * y + c) % _WORD == z for (x, y), z in points), "non-affine data")
    return [a, b, c]


def infer(linux, guest, current):
    """Replay a full calibration sweep, then offer at most one new effect family."""
    _check_model(current)
    _require(current["bytes"] is not None or current["mark"] is None, "out-of-order stage")
    _require(_vector(linux, 66) and _vector(guest, 66), "incomplete sweep")
    seen, groups = set(), set()
    points = []
    outputs = {command: set() for command in _MARK}
    before = 0
    for expected, actual in zip(linux, guest):
        check_row(expected)
        check_row(actual)
        _require(expected[:3] == actual[:3] and expected[3] == 0, "unpaired or failed reference")
        source, command, start, _, words, end = expected
        x, y, initial, _ = start
        # Labels distinguish measurements only. Every label must satisfy
        # the very same rule, and no label is available to the renderer.
        group = (source, x, y)
        key = (group, initial, command)
        _require(key not in seen, "duplicate stimulus")
        seen.add(key)
        groups.add(group)
        if command == _READ:
            points.append(((x, y), words[1]))
            family = "bytes"
        else:
            outputs[command].add(end[2])
            family = "mark"
        if current[family] is None:
            _require(actual[3] == -25, "missing rule already has behavior")
        else:
            _require(actual == expected, "installed rule regressed")
            before += 1

    # Each distinct size/position must have both initial marks and every
    # command. The row checks and uniqueness bound every group to six.
    _require(len(groups) * 2 * len(_COMMANDS) == len(seen), "unbalanced sweep")
    _require(all(len(bits) == 1 for bits in outputs.values()), "nonconstant mark")
    learned = {"bytes": _fit(points), "mark": [bool(next(iter(outputs[cmd]))) for cmd in _MARK]}
    for key, prior in current.items():
        _require(prior is None or prior == learned[key], "installed source disagrees with data")
    advanced = next((name for name in ("bytes", "mark") if current[name] is None), "stable")
    proposal = {"bytes": learned["bytes"].copy(),
                "mark": None if advanced == "bytes" else learned["mark"].copy()}
    return {"learned": learned, "next": proposal, "advanced": advanced,
            "before": before, "total": len(guest)}


def render(model):
    """Return the complete canonical Rust module. No output is written here."""
    _check_model(model)
    coeff, marks = model["bytes"], model["mark"]
    lines = [
        _HEADER + json.dumps(model, sort_keys=True, separators=(",", ":")),
        "// Generated by apps/abi_resolver/evolution/synthesis.py.",
        "use super::Effect;",
        "",
        "pub fn query(command: u64, size: u64, position: u64) -> Option<Effect> {",
    ]
    if coeff is None and marks is None:
        lines += ["    let _ = (command, size, position);", "    None"]
    else:
        if coeff is None:
            lines.append("    let _ = (size, position);")
        lines.append("    match command {")
        if coeff is not None:
            a, b, c = coeff
            lines += [
                f"        {_READ:#x} => {{",
                f"            let x = (size as u32).wrapping_mul({a});",
                f"            let y = (position as u32).wrapping_mul({b});",
                f"            Some(Effect::Bytes(x.wrapping_add(y).wrapping_add({c})))",
                "        }",
            ]
        if marks is not None:
            for command, bit in zip(_MARK, marks):
                lines.append(f"        {command:#x} => Some(Effect::Mark({str(bit).lower()})),")
        lines += ["        _ => None,", "    }"]
    return "\n".join([*lines, "}", ""])


def parse(source):
    """Recognize only exact canonical modules, including their final newline."""
    _require(type(source) is str and len(source) <= 3000 and source.isascii()
             and source.startswith(_HEADER), "invalid projection source")
    header = source[len(_HEADER):].partition("\n")[0]
    _require(len(header) < 96, "oversized projection header")
    model = json.loads(header)
    _require(render(model) == source, "noncanonical projection source")
    return model
