"""An opt-in S3 build. Only the private hello_world launcher can be changed.

Read the previous search program from the executing ELF. Before compilation
require exact membership in the generator from the read-only boot image.
The wire selector supplies neither a policy nor code. The sealed measurements
are for the next independent reviewer, never a boot or promotion permit.
"""
import base64
import hashlib
from pathlib import Path
import re
from time import monotonic_ns

# Read the actual peer installed and hashed by install_guest_services.
TEMPLATE = Path("/usr/bin/kagiroi-codex-peer")
LAUNCHER = "apps/hello_world/src/self_host_driver.rs"
SEED = "KGS3UP1:seed"
FILES = (
    "libraryOS/displayos/src/browser.rs",
    "libraryOS/displayos/src/browser_shell.rs",
    "libraryOS/linux_compat/src/server/private_workspace/native.rs",
    "apps/hello_world/src/main.rs",
    "libraryOS/diagnosticsos/src/telemetry.rs",
    "libraryOS/storageos/src/core/workspace_image.rs",
)


def require(ok):
    if not ok:
        raise ValueError("self-host updater integrity check failed")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def load(image, scan=None):
    # No invocation of the command-line or socket handling code.
    ns = {"__name__": "kagiroi.self_host.updater", "_scan": scan}
    if STANDALONE in image:
        # Compile each byte once on load. The standalone search can share
        # its prefix, the next search also isolates the immutable suffix.
        # Winners still run every section in a fresh namespace.
        a = image.index(b"\n# BEGIN KAGIROI DELIVERY\n")
        b = image.index(b"# END KAGIROI DELIVERY\n")
        require(0 < a < b < len(image))
        parts = ((image[:a], image[a:b], image[b:]) if SHARE_MARKER in image
                 else (image[:a], image[a:]))
        codes = [compile(part, "sealed-" + sha(part), "exec") for part in parts]
        for code in codes:
            exec(code, ns)
        if PREPARED_FRAME in image:
            # The fixed packet header is checked against the actual encoder
            # once per load. The final delivery still measures every frame.
            require(ns["_frame"] == len(ns["line"](dict(i=0, data=""))))
            # This exact middle section was compiled and executed above.
            # Reuse it only after checking the complete codec projection.
            policy = ns["DELIVERY"]
            require(policy in ns["SOLUTIONS"] and
                    parts[1] == b"\n# BEGIN KAGIROI DELIVERY\n" + ns["region"](*policy))
            ns["_sources"][policy] = parts[1]
            ns["_code"][parts[1]] = codes[1]
        ns["_code"][parts[0]] = codes[0]
        if len(parts) == 3:
            ns["_code"][parts[2]] = codes[2]
    else:
        exec(compile(image, "sealed-updater", "exec"), ns)
    return ns


# These switches compose two independent rewrites of the current updater.
# A cache holds compiled code, never a result, data packet or namespace.
REUSE_SOLUTION = 1
REUSE_TRIAL = 2
BASE = b"\n# BEGIN KAGIROI SEARCH\n"
COMPILE = b"""
_code = {}
_hits = 0
def compile_once(source, name):
    global _hits
    if source in _code:
        _hits += 1
        return _code[source]
    require(len(_code) < 10)
    result = compile(source, name, "exec")
    _code[source] = result
    return result
"""
SOLUTION = b"""
def run_solution(image, ns):
    exec(compile_once(image, "solution-" + image_id(image)), ns)
"""
# Once both compilers are reusable, share the stable parts of the
# solution, too. Run *all* its bytes in order in a fresh namespace.
SPLIT = rb"""
def run_solution(image, ns):
    a = image.index(b"\n# BEGIN KAGIROI DELIVERY\n")
    b = image.index(b"# END KAGIROI DELIVERY\n")
    require(0 < a < b < len(image))
    for source in (image[:a], image[a:b], image[b:]):
        exec(compile_once(source, "part-" + image_id(source)), ns)
"""
SHARED_SPLIT = rb"""
from functools import lru_cache
@lru_cache(4)
def sections(x):
    a=x.index(b"\n# BEGIN KAGIROI DELIVERY\n")
    b=x.index(b"# END KAGIROI DELIVERY\n")
    require(0<a<b<len(x))
    return x[:a],x[a:b],x[b:]
def run_solution(image, ns):
    for source in sections(image):
        exec(compile_once(source, "part"), ns)
"""
COST = b"""
def trial_cost(body):
    require(0 < len(body) <= LIMIT + 512 and CHUNK == 3072)
    count = (len(body) + CHUNK - 1) // CHUNK
    # 3072 is divisible by three. Only the final frame can have padding.
    fixed = count * len(line(dict(i=0, data=""))) + max(0, count - 10)
    return 4 * ((len(body) + 2) // 3) + fixed, count
"""

# Each match emits at most 258 bytes and needs at least a length bit and
# a distance bit. Literals and stored bytes cost more. Ignore all block
# overhead, partial groups and any preset dictionary ID, counting only the
# 2+4 byte zlib wrapper and two bits per complete group (RFC 1950/1951).
# Framing cost is monotone and the first recipe wins ties. The separate
# verifier still evaluates all four codecs on every input.
BOUND = b"""
def settled(size, body):
    return len(body) <= 6 + size // 1032
"""
ACCELERATED = (4, 5, 6, 7)  # bounded search; Python, Rust, portable SIMD, NEON assembly

# Profiles 8..12 retain exactly the parent's splice implementation (3..7).
# A literal can end at most one previously unseen triple. A length/distance
# pair can end at most two: all further triples in the match occur at earlier
# offsets, including when a backward reference overlaps itself. These tokens
# cost at least one and two bits respectively. Stored bytes cost eight.
# Count only occupied buckets, then add the zlib header and trailer. This
# bound is used only AFTER evaluating the preset-dictionary alternative.
STANDALONE = b"""
def dominated(cost, data):
    return cost <= trial_cost(bytes(_scan.floor(data)))[0]
"""
EXTENDED = range(8, 13)
SHARED = range(13, 18)
PREPARED = range(18, 23)
PREPARED_FRAME = b"\n_frame = 18\n"
NEXT = {child - 5: child for family in (EXTENDED, SHARED, PREPARED) for child in family}
# At least two bits per complete 258 bytes plus the block header and
# end marker (a stored block costs more), and a 4-byte dictionary id.
SHARE_MARKER = b"\ndef dict_floor(n):\n    return 10+(11+2*(n//258))//8\n"


def native_scan(library):
    import ctypes
    scan = library.kagiroi_spans_v1
    scan.argtypes = (ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32)
    scan.restype = ctypes.c_uint64
    triples = library.kagiroi_triples_v1
    triples.argtypes = (ctypes.c_char_p, ctypes.c_size_t)
    triples.restype = ctypes.c_uint32

    def floor(target):
        require(type(target) is bytes and 0 < len(target) <= 65536)
        count = triples(target, len(target))
        require(count <= max(0, len(target) - 2))
        return 6 + (count + 7) // 8

    def difference(mode, base, target):
        require(type(base) is bytes and type(target) is bytes and mode in (0, 1, 2)
                and max(len(base), len(target)) <= 65536)
        result = scan(base, len(base), target, len(target), mode)
        left, right = result >> 32, result & 0xffffffff
        require(left + right <= min(len(base), len(target)))
        return result.to_bytes(8, "big") + target[left:len(target)-right]

    difference.floor = floor
    return difference


def check_floor(floor):
    # The independent verifier computes these sizes outside the VM. Include
    # a maximum length, self overlap and a corpus with many hash collisions.
    cases = (b"a", b"ab", b"abc", b"A" * 65536, b"AB" * 1024,
             bytes(range(256)) * 4, b"".join(hashlib.sha256(bytes([n])).digest() for n in range(256)))
    receipt = hashlib.sha256()
    expected = (6, 6, 7, 7, 7, 38, 966)
    require(len(cases) == len(expected))
    for data, known in zip(cases, expected):
        size = floor(data)
        require(size == known)
        receipt.update(size.to_bytes(4, "big"))
    return receipt.hexdigest()


def check_native(scan, reference):
    # Exercise the loaded ABI before any measured run, including unequal
    # lengths, binary zeros, vectors at the end of the buffer and every lane.
    seed = bytes(range(256)) * 256
    cases = [(b"", b""), (b"", seed), (seed, b""), (seed, seed)]
    for i in range(129):
        cases.append((seed[:193], seed[:i] + bytes([seed[i] ^ 1]) + seed[i+1:193]))
        cases.append((seed[:i] + b"\0" + seed[i:255], seed[:255]))
    receipt = hashlib.sha256()
    for old, new in cases:
        expected = reference(old, new)
        for mode in range(3):
            require(scan(mode, old, new) == expected)
        receipt.update(hashlib.sha256(expected).digest())
    return receipt.hexdigest()


def generated(flags):
    require(type(flags) is int and (0 <= flags <= 7 or flags in NEXT.values()))
    if flags in PREPARED:
        parent = generated(flags - 5)
        header = b'\n_frame = len(line(dict(i=0, data="")))\n'
        require(parent.count(header) == 1)
        return parent.replace(header, PREPARED_FRAME)
    if flags in SHARED:
        # Keep the helper inside the existing 1536-byte boot argument.
        parent = generated(flags - 5)
        comment = b"    # 3072 is divisible by three. Only the final frame can have padding.\n"
        require(parent.count(comment) == 1)
        parent = parent.replace(b'count * len(line(dict(i=0, data="")))', b'count * _frame')
        parent = parent.replace(b'def trial_cost(body):', b'_frame = len(line(dict(i=0, data="")))\ndef trial_cost(body):')
        require(parent.count(SPLIT) == 1)
        return SHARE_MARKER + parent.replace(comment, b"").replace(SPLIT, SHARED_SPLIT)
    if flags in EXTENDED:
        parent = generated(flags - 5)
        if flags in (8, 9):
            parent = parent.replace(SPLIT, SPLIT + b'    ns["_scan"] = _scan\n')
        return parent + STANDALONE
    if flags in ACCELERATED:
        if flags == 4:
            return generated(3) + BOUND
        binding = b'    ns["_scan"] = _scan\n'
        helper = b'\ndef splice(base, data):\n    return _scan(%d, base, data)\n' % (flags - 5)
        return COMPILE + SPLIT + binding + COST + BOUND + helper
    solution = SPLIT if flags == 3 else SOLUTION if flags & REUSE_SOLUTION else b""
    return (COMPILE if flags else b"") + solution + (COST if flags & REUSE_TRIAL else b"")


def program(template, flags, block):
    require(generated(flags) == block)
    edits = []
    prepared = flags in PREPARED
    if prepared:
        flags -= 5
    shared = flags in SHARED
    if shared:
        # Only the deterministic source projection and its hash are memoized.
        # The winning codec runs again, including damage and recovery.
        edits.append((b"def solve_update(original, base, target):",
                      b"_editions = {}\n\ndef solve_update(original, base, target):"))
        edits.append((b"    image = edition(original, SOLUTIONS[winner])",
                      b"    key = original, winner\n"
                      b"    if key not in _editions:\n"
                      b"        image = edition(original, SOLUTIONS[winner])\n"
                      b"        if len(_editions) == 4: _editions.clear()\n"
                      b"        _editions[key] = image, image_id(image)\n"
                      b"    image, solution_id = _editions[key]"))
        edits.append((b"frames, image_id(image), image_id(body)", b"frames, solution_id, image_id(body)"))
        # Use identical bytes for a codec trial and the middle section of
        # its winning source. It is still executed afresh in both domains.
        projection = b'b"\\n# BEGIN KAGIROI DELIVERY\\n" + region(*policy)'
        if prepared:
            # Keep only the four immutable trial sources. Never keep a
            # namespace, input, encoded body, verdict or timing sample.
            edits.append((b"def trial_module(original, policy):\n",
                          b"_sources = {}\n_source_hits = 0\n\ndef trial_module(original, policy):\n"
                          b"    global _source_hits\n"
                          b"    require(policy in SOLUTIONS)\n"
                          b"    if policy not in _sources:\n"
                          b"        _sources[policy] = " + projection + b"\n"
                          b"    else:\n        _source_hits += 1\n"))
            projection = b"_sources[policy]"
        edits.append((b"    source = region(*policy)\n", b"    source = " + projection + b"\n"))
        # The functions created by exec reference their own globals. Break
        # those cycles inside the timed work, after the last decoder call.
        for check, namespace in ((b'        require(trial["decode_image"](base, body) == target)\n', b"        trial"),
                                 (b'    require(ns["decode_image"](base, body) == target)\n', b"    ns")):
            edits.append((check, check + namespace + b".clear()\n"))
        flags -= 5
    if flags in EXTENDED:
        require(template.count(b'SOLUTIONS = (("Z9", "SPLICE"), ("Z9", "DICTIONARY"), ("Z1", "NONE"), ("Z9", "NONE"))\n') == 1)
        loop = b"    for i, policy in enumerate(SOLUTIONS):\n"
        guard = b"        if i == 2 and dominated(best[0], target):\n            break\n"
        if shared:
            # With no preset dictionary zlib omits DICTID. The splice
            # must beat both independent lower bounds, including framing.
            guard = (b"        if i == 1 and base and best[0] <= trial_cost(bytes(dict_floor(len(target))))[0]"
                     b" and dominated(best[0], target):\n            break\n" + guard)
        edits.append((loop, loop + guard))
        flags -= 5
    if flags in ACCELERATED:
        edits.append((b"            best = score\n    cost, frames, winner = best",
                      b"            best = score\n"
                      b"        if i == 0 and base is not None and settled(len(target), body):\n"
                      b"            break\n    cost, frames, winner = best"))
        if flags != 4:
            start = template.index(b"def difference(base, data):")
            end = template.index(b"# END KAGIROI SEARCH\n")
            require(0 < start < end)
            edits.append((template[start:end], b"difference = splice\n"))
        flags = 3
    if flags:
        edits.append((BASE, block + BASE))
    if flags & REUSE_SOLUTION:
        edits.append((b'    exec(compile(image, "solution-" + image_id(image), "exec"), ns)\n',
                      b'    run_solution(image, ns)\n'))
    if flags & REUSE_TRIAL:
        trial_name = b'"trial"' if shared else b'"trial-" + image_id(source)'
        edits.extend([(b'    exec(compile(source, "trial-" + image_id(source), "exec"), ns)\n',
                       b'    exec(compile_once(source, ' + trial_name + b'), ns)\n'),
                      (b"score = (*packet_cost(body), i)", b"score = (*trial_cost(body), i)")])
    for old, new in edits:
        require(template.count(old) == 1)
        template = template.replace(old, new)
    return template


def ticket(history):
    require(type(history) is list and all(type(i) is int for i in history))
    if history == [0]:
        return SEED
    require(history[:2] in ([0, 1], [0, 2])
            and (len(history) == 2 or history[2] in (3, *ACCELERATED))
            and all(NEXT.get(parent) == child for parent, child in zip(history[2:], history[3:])))
    path = "".join(map(str, history))
    code = base64.b64encode(generated(history[-1])).decode("ascii")
    result = f"KGS3UP1:{path}:{code}"
    require(len(result) <= 1536)
    return result


def bind(template, value, scan=None):
    require(type(value) is str and 0 < len(value) <= 1536)
    if value == SEED:
        return [0], template, load(template, scan)
    match = re.fullmatch(r"KGS3UP1:(0[12][0-9]*):([A-Za-z0-9+/]+=*)", value)
    require(match)
    # The first three profiles are single digits. Later edges have one
    # permitted successor, so no variable-width identifier is ambiguous.
    history = list(map(int, match[1][:3]))
    tail = match[1][3:]
    while tail:
        child = NEXT.get(history[-1])
        require(child is not None and tail.startswith(str(child)))
        history.append(child)
        tail = tail[len(str(child)):]
    require(ticket(history) == value)
    embedded = base64.b64decode(match[2], validate=True)
    image = program(template, history[-1], embedded)
    return history, image, load(image, scan)


def propose(template, current, challenge, scan=None):
    choices = [current]
    if current < 3:
        choices.extend(current | flag for flag in (REUSE_SOLUTION, REUSE_TRIAL) if not current & flag)
    if current in (1, 2) and scan is not None:
        choices.extend(ACCELERATED)
    if current in NEXT and hasattr(scan, "floor"):
        choices.append(NEXT[current])
    scores = [[flag, 0, 0] for flag in choices]
    # Use the same sealed training payloads for every implementation. Cold
    # caches are created separately for each ordering. No timing from the
    # subsequent OS repair challenge is available during this decision.
    for turn in range(2):
        images = [program(template, flag, generated(flag)) for flag in choices]
        modules = [load(image, scan) for image in images]
        for kind in (3, 1, 4, 0, 2, 5):
            pair = modules[0]["update_inputs"](template, challenge, kind)
            result = None
            for j in (reversed(range(len(choices))) if turn else range(len(choices))):
                row = modules[j]["solve_update"](images[j], *pair)
                require(result is None or (row[:3], row[4]) == result)
                result = row[:3], row[4]
                scores[j][1 + turn] += row[5] + row[6]
    # A faster algorithm alone must not be used as evidence for an ISA.
    # Require both orders to improve over the parent AND each simpler control.
    eligible = [r for r in scores[1:] if all(r[i] < ref[i] for i in (1, 2) for ref in scores
                if ref is scores[0] or 3 <= ref[0] <= 4 and ref[0] < r[0])]
    choice = min(eligible, key=lambda r: r[1] + r[2])[0] if eligible else current
    return [choice, sha(program(template, choice, generated(choice))), scores]


def private_damage(target, challenge, proposal, index):
    # Generate only *after* the search has committed to a successor. Each
    # trial uses temporary data, never writes the damaged source or runs it.
    key = hashlib.sha256(f"{challenge}/{proposal}/{index}".encode("ascii")).digest()
    offset = int.from_bytes(key[:4], "little") % (len(target) - 256)
    stamp = key[4:20]
    if index == 0:
        return target[:offset] + bytes([target[offset] ^ 1]) + target[offset+1:]
    if index == 1:
        return target[:offset] + stamp + target[offset:]
    if index == 2:
        return target[:offset] + target[offset + 32 + key[20] % 128:]
    if index == 3:
        return target[:offset] + stamp + target[offset+16:]
    if index == 4:
        return target[:offset] + stamp + target[offset+16:-32] + key
    return target[:len(target)-1-int.from_bytes(key[21:23], "big") % (len(target)//2)]


def compare_variants(template, scan, pairs):
    # Extra cold controls on the exact same unseen inputs. Keep the classic
    # exhaustive search (3) in both orders, independently of the winner.
    programs = [program(template, f, generated(f)) for f in (3, *ACCELERATED)]
    modules = [load(p, scan) for p in programs]
    rows = []
    for n in range(12):
        order = list(range(len(programs)))
        if (n < 6) == bool(n % 2):
            order.reverse()
        answer = None
        for j in order:
            result = modules[j]["solve_update"](programs[j], *pairs[n % 6])
            require(answer is None or answer == (result[:3], result[4]))
            answer = result[:3], result[4]
            rows.append([n, j, *result])
    return dict(rows=rows, caches=[[len(m["_code"]), m["_hits"]] for m in modules])


def advance(checkout, expected, value, challenge, native=None):
    require(re.fullmatch("[0-9a-f]{32}", challenge))
    started = monotonic_ns()
    template = TEMPLATE.read_bytes()
    scan = None
    if native is not None:
        scan, library_digest = native
        preflight = check_native(scan, load(template)["difference"])
        floor_preflight = check_floor(scan.floor)
    history, image, active = bind(template, value, scan)
    require(scan is not None or history[-1] <= 3)
    ready = monotonic_ns()
    offer = propose(template, history[-1], challenge, scan)
    next_profile = offer[0]
    proposed = history if next_profile == history[-1] else [*history, next_profile]
    carried = ticket(proposed)
    lineage, successor, child = bind(template, carried, scan)
    require(proposed == lineage and sha(successor) == offer[1])
    selected = monotonic_ns()
    arms = []
    for profile in proposed:
        if profile == history[-1]:
            arms.append((image, active))
        elif profile == next_profile:
            arms.append((successor, child))
        else:
            prior = program(template, profile, generated(profile))
            arms.append((prior, load(prior, scan)))
    pairs, samples, rows, trial_counts = [], [], [], []
    for i, name in enumerate(FILES):
        target = (checkout / name).read_bytes()
        require(512 <= len(target) <= active["LIMIT"] - 32 and sha(target) == expected[name])
        damaged = private_damage(target, challenge, offer[1], i)
        require(damaged != target)
        pairs.append((damaged, target))
        samples.append([name, sha(damaged), sha(target)])
    for n in range(12):
        damaged, target = pairs[n % 6]
        order = list(range(len(arms)))
        if (n < 6) == bool(n % 2):
            order.reverse()
        for j in order:
            source, module = arms[j]
            extended = proposed[j] in NEXT.values()
            if extended:
                before = len(module["_code"]) + module["_hits"]
            result = module["solve_update"](source, damaged, target)
            if extended:
                # Three calls compile the complete winning program. The
                # remainder are the distinct codec trials actually executed.
                trial_counts.append(len(module["_code"]) + module["_hits"] - before - 3)
            rows.append([n, j, *result])

    caches = [[len(m.get("_code", {})), m.get("_hits", 0)] for _, m in arms]
    tested = monotonic_ns()
    extra = {}
    if native is not None:
        extra["native"] = dict(sha256=library_digest, preflight=preflight,
                               standalone=dict(preflight=floor_preflight, trials=trial_counts,
                                               floors=[scan.floor(data) for _, data in pairs]),
                               controls=compare_variants(template, scan, pairs))
        if proposed[-1] in PREPARED:
            module = arms[-1][1]
            extra["native"]["standalone"].update(
                sources=[sha(data) for data in module["_sources"].values()],
                source_reuses=module["_source_hits"])

    # Use the winning delivery to construct the actual file consumed by
    # Cargo, including the generated function inside the launcher argument.
    applying = monotonic_ns()
    path = checkout / LAUNCHER
    original = path.read_bytes()
    marker = SEED.encode("ascii")
    require(sha(original) == expected[LAUNCHER] and original.count(marker) == 1)
    current = original.replace(marker, value.encode("ascii"))
    wanted = original.replace(marker, carried.encode("ascii"))
    delivery = active["solve_update"](image, current, wanted)
    policy = active["SOLUTIONS"][delivery[0]]
    worker = load(active["edition"](image, policy), scan)
    body = worker["encode_image"](current, wanted)
    actual = worker["decode_image"](current, body)
    require(actual == wanted and sha(body) == delivery[4])
    path.write_bytes(actual)
    expected[LAUNCHER] = sha(actual)
    require(path.read_bytes() == actual)
    finished = monotonic_ns()
    if native is not None:
        extra["native"]["timeline_ns"] = dict(prepare=ready-started, choose=selected-ready,
                                              holdout=tested-selected, controls=applying-tested,
                                              apply=finished-applying, total=finished-started)
    return dict(schema="kagiroi.self_host.updater.v2" if native is not None else "kagiroi.self_host.updater.v1",
                challenge=challenge, history=history, proposal=offer,
                active=sha(image), launcher=sha(actual), previous=sha(current), delivery=delivery,
                inputs=samples, rows=rows, caches=caches, template=sha(template), per_task_ns=active["TASK_NS"], **extra)
