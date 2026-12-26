"""Fixed, in-memory compiler for the disconnected reader experiment."""
def compile_reader(source):
    # This language has two expressions, no general evaluator or imports.
    get = lambda i: bytes((32, i))
    number = lambda i: bytes((65, i))
    if source == "2 if offset == 0 else 1":
        body = number(2) + number(1) + get(0) + b"\x45\x1b"
    elif source == "remaining":
        body = get(1)
    else:
        raise ValueError("unknown policy")
    # export next(i32 offset, i32 remaining) -> i32
    head = bytes.fromhex("0061736d0100000001070160027f7f017f03020100070801046e65787400000a")
    return head + bytes([len(body)+4, 1, len(body)+2, 0]) + body + b"\x0b"


def propose(generation, reads, transfers, cost, *, merged=False):
    if type(merged) is not bool or reads != 8 or transfers < 0 or transfers > 8*reads:
        raise ValueError("bad sample")
    if merged and generation in (1, 3) and transfers != reads:
        raise ValueError("unexpected merged transfer count")
    if generation == 0 and transfers == 0 and cost is None:
        # A small first request, then one sector at a time.
        source = "2 if offset == 0 else 1"
        return 1, 3, source, compile_reader(source)
    if generation == 1 and cost is None and (transfers > reads or merged):
        # The second expression is also a control. If the service already
        # combines the reads, a tie must not count as an improvement.
        source = "remaining"
        return 1, 1, source, compile_reader(source)
    if generation == 3 and cost and transfers >= reads and (not merged or cost == reads):
        if transfers < cost:
            return 2, 0, "review", b""
        return 3, 0, "hold", b""
    raise ValueError("no admissible next trial")


previous_cost = None
previous_mode = None


def lab_turn(tag, generation):
    global previous_cost, previous_mode
    op, nonce, index, seq, count, total, prior = input().split()
    if op not in ("score", "score-merged") or nonce != tag or int(index) != generation:
        raise ValueError("unrelated sample")
    if (previous_mode is None) != (generation == 0) or previous_mode not in (None, op):
        raise ValueError("changed reader")
    previous_mode = op
    kind, prediction, source, binary = propose(generation, int(count), int(total), previous_cost,
                                               merged=op == "score-merged")
    if generation == 1:
        previous_cost = int(total)
    print("reply", tag, generation, seq, count, total, prior, kind, prediction,
          source.encode().hex(), binary.hex() or "-", flush=True)
