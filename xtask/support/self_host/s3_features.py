"""Synthesize recovery programs for the private S3 launcher transfer.

Each instruction is an XOR of selected data fragments. The complete program
is carried by the signed launcher. No received bytes are Python source.
"""
import hashlib
import os
from time import monotonic_ns

SEED = "KGS3UP1:seed"
TAG = "KGS3FX1:"
LAUNCHER = "apps/hello_world/src/self_host_driver.rs"
FRAGMENTS = 8
MASKS = range(1, 1 << FRAGMENTS)
BUDGET_NS = 3_000_000_000


def require(ok):
    if not ok:
        raise ValueError("invalid feature transition")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def equation(mask, fragments):
    result = 0
    while mask:
        bit = mask & -mask
        result ^= fragments[bit.bit_length() - 1]
        mask ^= bit
    return result


def reduce_rows(program, missing, values):
    """Eliminate unknowns over GF(2). Each value is a whole fragment."""
    pivots = {}
    for mask, value in zip(program, values):
        mask &= missing
        while mask:
            pivot = mask & -mask
            if pivot not in pivots:
                pivots[pivot] = (mask, value)
                break
            other, rhs = pivots[pivot]
            mask ^= other
            value ^= rhs
        if not mask and value:
            raise ValueError("inconsistent repair fragment")
    return pivots


def covers(program, missing):
    return len(reduce_rows(program, missing, [0] * len(program))) == missing.bit_count()


def choose(program):
    # Freeze the shortest still failing example before searching. Among
    # programs that fix it, prefer the most new cases at the same loss count,
    # then the fewest XOR operands. Never replace a previously acquired row.
    failures = [m for m in MASKS if not covers(program, m)]
    if not failures:
        raise ValueError("no unmet fragment recovery requirement")
    target = min(failures, key=lambda m: (m.bit_count(), m))
    peers = [m for m in failures if m.bit_count() == target.bit_count()]
    def score(row):
        return -sum(covers(program + bytes([row]), m) for m in peers), row.bit_count(), row
    row = min((r for r in MASKS if covers(program + bytes([r]), target)), key=score)
    return target, program + bytes([row])


def unavailable(program, difference):
    # Changing these data bits changes precisely these repair fragments.
    return sum(1 << i for i, row in enumerate(program) if (row & difference).bit_count() % 2)


def choose_joint(program):
    # Find a smallest indistinguishable pair of transfers, allowing both
    # data and repair packets to disappear. There is no last such pair.
    losses = [(m.bit_count() + unavailable(program, m).bit_count(), m) for m in MASKS]
    distance, target = min(losses)
    peers = [m for weight, m in losses if weight == distance]
    # For a minimum loss the only ambiguous difference is the target
    # itself. A new row must distinguish that pair and as many peers as
    # possible. The extra packet has to survive this particular loss.
    def distinguishes(row, m):
        return (row & m).bit_count() % 2
    def score(row):
        return -sum(distinguishes(row, m) for m in peers), row.bit_count(), row
    row = min((r for r in MASKS if distinguishes(r, target)), key=score)
    return target, program + bytes([row])


def ticket(program):
    return TAG + program.hex() if program else SEED


def open_program(value, *, joint=False):
    if value == SEED:
        return b""
    require(type(value) is str and value.startswith(TAG) and len(value) <= 65536)
    raw = bytes.fromhex(value[len(TAG):])
    require(ticket(raw) == value and (joint or len(raw) <= FRAGMENTS))
    program = b""
    for index, row in enumerate(raw):
        _, generated = (choose_joint if index >= FRAGMENTS else choose)(program)
        require(generated[-1] == row)
        program = generated
    return program


def split(data):
    require(type(data) is bytes and FRAGMENTS <= len(data) <= 65536)
    size = (len(data) + FRAGMENTS - 1) // FRAGMENTS
    padded = data.ljust(size * FRAGMENTS, b"\0")
    return [int.from_bytes(padded[i:i + size], "big") for i in range(0, len(padded), size)]


def recover(program, kept, parity, missing, length, lost=0):
    require(len(parity) == len(program) and len(kept) == FRAGMENTS and 0 <= missing < 1 << FRAGMENTS)
    require(0 <= lost < (1 << len(program)))
    if lost:
        program = bytes(r for i,r in enumerate(program) if not lost & (1 << i))
        parity = [r for i,r in enumerate(parity) if not lost & (1 << i)]
    data = list(kept)
    require(all(not data[j] for j in range(FRAGMENTS) if missing & (1 << j)))
    rhs = [value ^ equation(mask, data) for mask, value in zip(program, parity)]
    pivots = reduce_rows(program, missing, rhs)
    if len(pivots) != missing.bit_count():
        return None
    for bit in sorted(pivots, reverse=True):
        mask, value = pivots[bit]
        data[bit.bit_length() - 1] = value ^ equation(mask ^ bit, data)
    size = (length + FRAGMENTS - 1) // FRAGMENTS
    raw = b"".join(v.to_bytes(size, "big") for v in data)
    require(not any(raw[length:]))
    return raw[:length]


class Transfer:
    """The owner holds partial data and the only right to commit a result."""
    def __init__(self, program, data, missing, lost=0):
        frames = split(data)
        self.kept = tuple(0 if missing & (1 << j) else v for j, v in enumerate(frames))
        self.missing = missing
        self.lost = lost
        self.length = len(data)
        self.digest = sha(data)
        self.active = program
        self.committed = False
        self.history = []

    def attempt(self, program, parity):
        require(not self.committed)
        old = self.active
        require(program == old or (program[:-1] == old and len(program) == len(old)+1))
        self.active = program
        try:
            value = recover(self.active, self.kept, parity, self.missing, self.length, self.lost)
            if value is None:
                outcome = "insufficient"
            elif sha(value) != self.digest:
                outcome = "invalid"
            else:
                outcome = "verified"
        except (ValueError, OverflowError):
            outcome = "invalid"
        if outcome != "verified":
            self.active = old
        else:
            self.committed = True
        self.history.append([program.hex(), outcome, self.active.hex()])
        return value if self.committed else None


def check_all(program, data, fault_origin=None):
    frames = split(data)
    parity = [equation(m, frames) for m in program]
    coverage = bytearray(32)
    for missing in MASKS:
        kept = [0 if missing & (1 << j) else v for j, v in enumerate(frames)]
        lost = unavailable(fault_origin, missing) if fault_origin is not None else 0
        result = recover(program, kept, parity, missing, len(data), lost)
        if result is not None:
            require(result == data)
            coverage[missing // 8] |= 1 << (missing % 8)
    return int.from_bytes(coverage, "little")


def advance(checkout, expected, value, challenge, replay, *, extend=False):
    start = monotonic_ns()
    require(not (extend and replay))
    parent = open_program(value, joint=extend or replay)
    joint = extend or (replay and len(parent) > FRAGMENTS)
    require(not joint or len(parent) >= FRAGMENTS)
    select = choose_joint if joint else choose
    if replay:
        require(parent)
        missing, proposed = select(parent[:-1])
        require(proposed == parent)
    else:
        missing, proposed = select(parent)
    selected = monotonic_ns()
    carried = ticket(proposed)
    path = checkout / LAUNCHER
    source = path.read_bytes()
    require(source.count(SEED.encode()) == 1 and sha(source) == expected[LAUNCHER])
    old = source.replace(SEED.encode(), value.encode())
    wanted = source.replace(SEED.encode(), carried.encode())
    # The challenge payload is unavailable to choose(). It exercises all
    # erasure patterns, including combinations outside the parent's needs.
    key = hashlib.sha256(challenge.encode() + proposed).digest()
    sample = key + source + key[::-1]
    before = check_all(parent, sample)
    after = check_all(proposed, sample)
    require(after & before == before and after & (1 << missing))
    require((before == after) == (replay or joint))
    extra = {}
    lost = 0
    if joint:
        origin = proposed[:-1]
        lost = unavailable(origin, missing)
        require(lost and before.bit_count() == after.bit_count() == 255)
        rejected = check_all(origin, sample, origin)
        repaired = check_all(proposed, sample, origin)
        require(rejected == 0 and repaired & (1 << missing))
        extra["joint"] = dict(lost=f"{lost:x}", before=f"{rejected:064x}", after=f"{repaired:064x}",
                              missing_total=lost.bit_count() + missing.bit_count())
    checked = monotonic_ns()
    transfer = Transfer(parent, wanted, missing, lost)
    frames = split(wanted)
    parity = [equation(row, frames) for row in proposed]
    size = (len(wanted) + FRAGMENTS - 1) // FRAGMENTS
    wire = b"".join(v.to_bytes(size, "big") for v in parity)
    recovery = None
    if not replay:
        retained = transfer.kept
        require(transfer.attempt(parent, parity[:-1]) is None and transfer.active == parent)
        # The same partial request survives a corrupted first delivery.
        broken = parity[:-1] + [parity[-1] ^ (1 << (8*size - 1))]
        require(transfer.attempt(proposed, broken) is None and transfer.active == parent)
        # Exercise the restored program on a separate, fresh request. Even
        # the seed must deliver a complete input before a retry is allowed.
        probe = key[::-1] + old + key
        restored = Transfer(transfer.active, probe, 1 if parent else 0)
        pieces = split(probe)
        output = restored.attempt(restored.active, [equation(r, pieces) for r in restored.active])
        require(output == probe and restored.committed and not transfer.committed and transfer.kept is retained)
        recovery = dict(program=restored.active.hex(), missing=restored.missing, output=sha(output),
                        attempts=restored.history, retained=sha(b"".join(v.to_bytes(size, "big") for v in retained)))
    actual = transfer.attempt(proposed, parity)
    require(actual == wanted and transfer.active == proposed)
    path.write_bytes(actual)
    expected[LAUNCHER] = sha(actual)
    require(path.read_bytes() == actual)
    finished = monotonic_ns()
    require(0 < finished - start <= BUDGET_NS)
    return dict(schema="kagiroi.self_host.recovery.v2" if joint else "kagiroi.self_host.recovery.v1",
                objective="new_feature", **extra,
                replay=replay, challenge=challenge, pid=os.getpid(), parent=parent.hex(),
                program=proposed.hex(), missing=missing, previous=sha(old), launcher=sha(actual),
                probe=sha(sample), before=f"{before:064x}", after=f"{after:064x}",
                parity_sha256=sha(wire), parity_bytes=len(wire), attempts=transfer.history, recovery=recovery,
                elapsed_ns=[selected-start, checked-selected, finished-checked])
