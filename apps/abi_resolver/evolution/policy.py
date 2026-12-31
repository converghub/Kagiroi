"""Pure, finite search over the Linux libOS instruction set.

The input to candidates() consists only of an old plan, loader and CPU
misses, syscall numbers and probe values. No program names, expected
application output, package list, arguments or identity reach the search.
"""
from itertools import product
import re

from resolve import MODES


def initial():
    return {"schema": 2, "mode": "system", "cpu_hint": False, "recipe": "00" * 11}


def decode(policy):
    if (not isinstance(policy, dict) or set(policy) != set(initial())
            or type(policy["schema"]) is not int or policy["schema"] != 2
            or policy["mode"] not in MODES or type(policy["cpu_hint"]) is not bool
            or not isinstance(policy["recipe"], str)
            or not re.fullmatch("[0-9a-f]{22}", policy["recipe"])):
        raise ValueError("invalid policy")
    code = bytes.fromhex(policy["recipe"])
    flags, minus, zero, plus, valid, rt, low, high, soft, hard, clocks = code
    if (flags & ~0xf7 or (flags & 4 and not clocks) or (flags & 32 and flags & 0x14 != 0x14)
            or ((minus or zero or plus) and not all(1 <= op <= 3 for op in code[1:4]))
            or rt & ~valid or (not rt and (low or high)) or (rt and not low)
            or not low <= high <= 99 or ((soft or hard) and not 8 <= soft <= hard <= 20)
            or clocks > 3):
        raise ValueError("malformed instruction")
    return code


def evaluate(ops, before, delta):
    """One nonblocking instruction, with Linux's error and rollback semantics."""
    op = ops[(delta >= 0) + (delta > 0)]
    amount = abs(delta)
    if op == 1:
        final = before + amount
        return (0, final) if final <= 32767 else (-34, before)
    if op == 2 and amount <= before:
        return 0, before - amount
    if op == 3 and before == 0:
        return 0, 0
    return -11, before


def infer_ops(sample):
    # Require a uniquely identified operation for each sign. No fallback
    # table when observations are ambiguous or contradictory.
    steps = sample["steps"]
    if sample["remove"] != 0 or not steps:
        return None
    solutions = []
    for ops in product(range(1, 4), repeat=3):
        if all(assigned == 0 and evaluate(ops, x, d) == (rc, y)
               for x, d, assigned, rc, y in steps):
            solutions.append(ops)
    return solutions[0] if len(solutions) == 1 else None


def infer_priorities(rows):
    if [row[0] for row in rows] != list(range(8)):
        return None
    valid = rt = 0
    limits = set()
    for key, low, high in rows:
        if low == high == -22:
            continue
        valid |= 1 << key
        if low == high == 0:
            continue
        if not 1 <= low <= high <= 99:
            return None
        limits.add((low, high))
        rt |= 1 << key
    if not valid or len(limits) > 1:
        return None
    return valid, rt, *next(iter(limits), (0, 0))


def infer_limits(rows):
    if len(rows) != 2 or rows[0] != rows[1] or rows[0][0] != 0:
        return None
    _, soft, hard = rows[0]
    if (not 256 <= soft <= hard <= 1 << 20 or soft & (soft - 1) or hard & (hard - 1)):
        return None
    return soft.bit_length() - 1, hard.bit_length() - 1


def infer_clocks(rows):
    if [row[0] for row in rows] != [0, 1]:
        return None
    mask = sum(1 << clock for clock, rc, *rest in rows
               if (rc, rest) == (0, [0, [0, 0, 0, 0], 0, 0, -22]))
    return (mask,) if mask else None


def infer_notifications(observed, reference):
    # A clock that can create and delete an inert timer still need not be
    # able to deliver an event. Only extend it on refusal at timer_settime.
    return (type(observed) is list and len(observed) == 2
            and all(type(n) is int for n in observed)
            and observed[0] in (-95, -38) and observed[1] == 0
            and reference == [0, 14, 14, 0, -2, True, True, True, True, 0]
            and all(type(reference[i]) is bool for i in range(5, 9)))


def infer_real(observed, reference, calls):
    """Require two observed missing calls and Linux's wall-time contract."""
    return ({102, 103}.issubset(calls)
            and observed == [-38, -38] and type(observed) is list
            and all(type(rc) is int for rc in observed)
            and reference == [0, [0, 0, 0, 0], *([-22] * 7), -14, -14, -14,
                              0, [2, 345], True, True, 0, 0, [0, 0, 0, 0]]
            and type(reference) is list
            and all(type(reference[i]) is bool for i in (14, 15))
            and all(type(reference[i]) is int for i in (0, *range(2, 13), 16, 17))
            and all(type(x) is int for i in (1, 13, 18) for x in reference[i]))


def infer_origins(observed, reference):
    """Only extend a working delivery path missing its cause or its sender."""
    for pair in (observed, reference):
        if type(pair) is not list or len(pair) != 2:
            return False
        for row in pair:
            if (type(row) is not list or len(row) != 7
                    or any(type(v) is not int for v in row[:5])
                    or any(type(v) is not bool for v in row[5:])
                    or row[:4] != [0, 10, 10, 0]):
                return False
    return (reference == [[0, 10, 10, 0, code, True, True] for code in (0, -6)]
            and observed != reference and observed[0][4] == 0 and observed[1][4] in (0, -6))


def infer_streams(observed, reference):
    """Require missing opens in both directions and independent status in Linux."""
    if (type(observed) is not list or observed != [-2, -2]
            or not all(type(rc) is int for rc in observed)
            or type(reference) is not list or len(reference) != 2):
        return False
    for access, row in enumerate(reference):
        if (type(row) is not list or not all(type(value) is int for value in row)
                or row != [1, 0o404000 | access, access, 0, 0o402000 | access, access]):
            return False
    return True


def infer_identity(observed, reference, calls):
    """Require both calls to be absent in an unchanged real/effective domain."""
    def both(sample, result):
        return (type(sample) is list and len(sample) == 2
                and all(type(row) is list and len(row) == 2 and row[0] is True
                        and type(row[1]) is int and row[1] == result for row in sample))
    return {143, 145}.issubset(calls) and both(observed, -38) and both(reference, 0)


def infer_lowest(observed, reference):
    # Use F_DUPFD as a control for the lower bound. The table must
    # allocate at the hole on publication, without a second close.
    if not isinstance(observed, list) or len(observed) != len(reference) or len(observed) != 3:
        return False
    for i, (actual, target) in enumerate(zip(observed, reference)):
        if (target != [i, [25, i, 0], [23, i, 0], [56, i, 0], [56, i, 1]]
                or not isinstance(actual, list) or len(actual) != len(target) or actual[:2] != target[:2]):
            return False
        for row, (op, _, flag) in zip(actual[2:], target[2:]):
            if (not isinstance(row, list) or len(row) != 3 or any(type(v) is not int for v in row)
                    or row[0] != op or row[2] != flag or not i <= row[1] < (1 << 31)):
                return False
    return observed != reference


def candidates(parent, misses, probes, reference):
    """Offer one change at a time. Recompute after each accepted change."""
    code = decode(parent)
    for mode in MODES[MODES.index(parent["mode"]) + 1:]:
        if mode in misses["imports"]:
            yield mode, dict(parent, mode=mode)
    if not parent["cpu_hint"] and misses["cpu"]:
        yield "cpu", dict(parent, cpu_hint=True)

    def patch(start, values):
        result = bytearray(code)
        result[start:start + len(values)] = bytes(values)
        child = dict(parent, recipe=result.hex())
        decode(child)
        return child

    calls = misses["calls"]
    if not code[0] & 1 and 194 in calls:
        yield "aliases", patch(0, [code[0] | 1])
    if not code[1] and 190 in calls:
        ops = infer_ops(reference["counters"])
        if ops:
            yield "counters", patch(1, ops)
    if not code[4] and (125 in calls or 126 in calls):
        params = infer_priorities(reference["priorities"])
        if params:
            yield "priorities", patch(4, params)
    if not code[8] and probes.get("limits") != reference["limits"]:
        pair = infer_limits(reference["limits"])
        if pair:
            yield "limits", patch(8, pair)
    if not code[10] and 107 in calls:
        clocks = infer_clocks(reference["clocks"])
        if clocks:
            yield "clocks", patch(10, clocks)
    if (code[10] & 2 and not code[0] & 4
            and infer_notifications(probes.get("notice"), reference.get("notice"))):
        yield "notifications", patch(0, [code[0] | 4])
    if not code[0] & 0x10 and infer_origins(probes.get("sender"), reference.get("sender")):
        yield "origins", patch(0, [code[0] | 0x10])
    if (code[0] & 0x14 == 0x14 and not code[0] & 32
            and infer_real(probes.get("real_clock"), reference.get("real_clock"), calls)):
        yield "interval", patch(0, [code[0] | 32])
    if not code[0] & 64 and infer_streams(probes.get("reopen_stream"), reference.get("reopen_stream")):
        yield "streams", patch(0, [code[0] | 64])
    if not code[0] & 128 and infer_identity(probes.get("same_ids"), reference.get("same_ids"), calls):
        yield "identity", patch(0, [code[0] | 128])
    if not code[0] & 2 and infer_lowest(probes.get("descriptors"), reference["descriptors"]):
        yield "descriptors", patch(0, [code[0] | 2])
