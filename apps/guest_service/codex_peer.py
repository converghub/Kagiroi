#!/usr/bin/python3.11
"""Dawn guest peer for constrained collaborative updates. No host prompts, credentials or model prose on the wire."""
import hashlib
import json
import os
import re
import select
import subprocess
import sys
import time
import _socket

CLI = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex"
CHANNEL = "/run/user/0/kagi-run"
ADDRESS = ("10.0.2.100", 1458)
VERSION = "kagiroi.drawing.peer.v4"
STUDY = "redraw"
ERRORS = ("unauthorized", "usageLimitExceeded", "badRequest", "contextWindowExceeded",
          "sandboxError", "responseStreamConnectionFailed", "responseStreamDisconnected",
          "httpConnectionFailed", "internalServerError", "serverOverloaded", "other_error")
MAX_TURNS = 6


class Stop(Exception):
    pass


def require(ok):
    if not ok:
        raise Stop()


def unique(pairs):
    require(len(dict(pairs)) == len(pairs))
    return dict(pairs)


def line(obj):
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=True, allow_nan=False).encode() + b"\n"


def identity(key, value):
    require(type(value) is str and re.fullmatch("[a-zA-Z0-9_.:-]{1,128}", value))
    return hashlib.sha256(("kagiroi.peer.id.v1:" + key + ":" + value).encode()).hexdigest()


def server_error(error):
    info = error.get("codexErrorInfo") if isinstance(error, dict) else None
    if isinstance(info, dict) and len(info) == 1:
        info = next(iter(info))
    return info if info in ERRORS else "other_error"


class Lines:
    def __init__(self, stream, owner, limit):
        self.fd = stream.fileno()
        self.owner = owner.fileno()
        self.limit = limit
        self.tail = b""
        self.total = 0
        self.poll = select.poll()
        self.poll.register(self.owner, select.POLLIN)
        self.poll.register(self.fd, select.POLLIN)

    def receive(self, deadline):
        while True:
            if b"\n" in self.tail:
                data, self.tail = self.tail.split(b"\n", 1)
                require(0 < len(data) <= self.limit)
                packet = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
                require(type(packet) is dict)
                return packet
            require(len(self.tail) <= self.limit)
            ms = int((deadline - time.monotonic()) * 1000)
            require(ms > 0)
            ready = dict(self.poll.poll(min(ms, 500)))
            require(self.owner not in ready)
            if self.fd in ready:
                data = os.read(self.fd, min(self.limit + 1, 16384))
                self.total += len(data)
                require(data and self.total <= 8 << 20)
                self.tail += data


def proposal(text):
    if text == "HOLD":
        return text
    require(type(text) is str and re.fullmatch("[RBA1-9MDP]{1,15}", text))
    depth = 0
    for c in text:
        if c in "MDP":
            require(depth >= 2)
            depth -= 1
        else:
            depth += 1
    require(depth == 1 and text != "RBD" and any(c in "RBA" for c in text))
    return text


def parse_final(text):
    """Accept only an entire expression, never an excerpt of a reply."""
    require(type(text) is str)
    if len(text) > 96 or not text.isascii():
        return "INVALID"
    word = text.strip()
    if word.startswith("`") and word.endswith("`") and len(word) >= 3:
        word = word[1:-1]
    try:
        return proposal(word.replace(" ", "").translate(str.maketrans("*/+", "MDP")))
    except Stop:
        return "INVALID"


def prompt(prior, stats, number=1):
    syntax = ("R rows, B page bytes, A consecutive unchanged editions 1 to 8. "
              "Use postfix * / + and digits 1 to 9. Each operator takes two previous values. "
              "Reply only a new postfix formula of 1 to 15 characters or HOLD. No tools or files.")
    if prior == "INVALID":
        require(number > 1 and stats == [])
        return ("Your reply was not one valid new postfix score. For example RA* means R times A. "
                "One variable is valid. End with exactly one value. " + syntax)
    if prior is None:
        require(stats == [])
        return ("Drawing revisions with similar sheet sizes. Several sheets change repeatedly "
                "while others are stable. Sometimes this pattern shifts. Choose which index pages "
                "to retain to minimize rebuild time at 25 to 55 percent capacity. Rank high first. "
                "Baseline RB/ is R divided by B. Favor a cheap rule. " + syntax)
    require(type(stats) is list and len(stats) == 7
            and all(type(n) is int and 0 <= n <= limit for n, limit in
                    zip(stats, [6144, 6144] + [3000000000] * 4 + [480])))
    a, b, c, d, e, f, w = stats
    require(0 < c <= e and 0 < d <= f)
    require(prior != "HOLD")
    formula = proposal(prior).translate(str.maketrans("MDP", "*/+"))
    score = (f"Baseline vs {formula}. Reused rows {a}/{b}, time median {c}/{d} ns, "
             f"p95 {e}/{f} ns, faster {w} of 480. ")
    if number == 1:
        ask = ("Improve the slow tail with a composite ranking." if len(prior) == 1 else
               "Try a simpler rule. A single variable is valid.")
        return prompt(None, []) + " Fresh measurement. " + score + ask
    return score + "Improve or stop. " + syntax


class Conversation:
    def __init__(self, child, owner):
        self.input = child.stdin
        self.events = Lines(child.stdout, owner, 512 << 10)
        self.thread = None
        self.turns = set()
        self.count = 0
        self.reconnecting = 0
        self.tokens = []

    def send(self, method, params, number=None):
        packet = dict(method=method, params=params)
        if number is not None:
            packet["id"] = number
        raw = line(packet)
        require(self.input.write(raw) == len(raw))
        self.input.flush()

    def response(self, number, deadline):
        for _ in range(128):
            obj = self.events.receive(deadline)
            require("error" not in obj)
            if "id" in obj:
                require(type(obj["id"]) is int and obj["id"] == number and "method" not in obj)
                return obj["result"]
            require(obj["method"] != "error" and not obj["method"].startswith(("turn/", "item/")))
        raise Stop()

    def start(self, stage, online=False, *, updating=False):
        deadline = time.monotonic() + 60
        self.send("initialize", dict(clientInfo=dict(name="kagiroi", version="1.0.0")), 1)
        self.response(1, deadline)
        self.send("initialized", {})
        if online:
            stage[0] = "connection_check"
            self.send("account/rateLimits/read", {}, 10)
            limits = self.response(10, deadline)["rateLimits"]
            stage[0] = "quota_check"
            require(not limits.get("rateLimitReachedType"))
            for k in ("primary", "secondary"):
                if limits.get(k):
                    require(limits[k]["usedPercent"] < 100)
        stage[0] = "thread_start"
        task = ("Improve how Kagiroi transfers its own running code." if updating else
                "Rank synthetic drawing pages by positive arithmetic.")
        reply = "Return one listed word." if updating else "Return one formula or HOLD."
        self.send("thread/start", dict(ephemeral=True, cwd="/", approvalPolicy="never",
                  sandbox="read-only", config=dict(web_search="disabled", project_doc_max_bytes=0,
                  mcp_servers={}, features=dict(shell_tool=False, unified_exec=False, goals=False,
                  multi_agent=False, plugins=False, apps=False, tool_search=False)),
                  baseInstructions=task + " No tools or files.",
                  developerInstructions=reply + " No commentary."), 2)
        result = self.response(2, deadline)
        stage[0] = "thread_policy"
        thread = result["thread"]
        require(thread["ephemeral"] is True and result["approvalPolicy"] == "never"
                and result["sandbox"]["type"] == "readOnly")
        self.thread = thread["id"]
        return identity("thread", self.thread)

    def answer(self, text, stage, parser=parse_final):
        require(self.thread and self.count < MAX_TURNS)
        self.count += 1
        self.tokens.append(None)
        n = self.count + 2
        deadline = time.monotonic() + 90
        self.send("turn/start", dict(threadId=self.thread, effort="low",
                  input=[dict(type="text", text=text, text_elements=[])]), n)
        # Notifications can race the response.
        seen, started, done, turn, result = False, False, False, None, None
        for _ in range(4096):
            obj = self.events.receive(deadline)
            stage[0] = "rpc"
            require("error" not in obj)
            if "id" in obj:
                require(type(obj["id"]) is int and obj["id"] == n and "method" not in obj and not seen)
                current = obj["result"]["turn"]["id"]
                seen = True
                stage[0] = "turn_events"
            else:
                kind = obj["method"]
                if kind == "error":
                    data = obj.get("params", {})
                    stage[0] = server_error(data.get("error"))
                    # The same server turn stays active. Never issue another request.
                    require(data.get("willRetry") is True and started and not done
                            and result is None and data.get("threadId") == self.thread
                            and turn == identity("turn", data.get("turnId"))
                            and stage[0] in ("responseStreamDisconnected",
                                             "responseStreamConnectionFailed", "httpConnectionFailed"))
                    self.reconnecting += 1
                    continue
                if kind == "thread/tokenUsage/updated":
                    data = obj["params"]
                    if (started and not done and data.get("threadId") == self.thread
                            and data.get("turnId") and identity("turn", data["turnId"]) == turn):
                        last = (data.get("tokenUsage") or {}).get("last") or {}
                        values = [last.get(k) for k in ("inputTokens","cachedInputTokens","outputTokens")]
                        if (all(type(v) is int and 0 <= v <= 10000000 for v in values)
                                and values[0] >= values[1]):
                            self.tokens[-1] = values
                    continue
                if not kind.startswith(("turn/", "item/")):
                    continue
                data = obj["params"]
                stage[0] = "event_thread"
                require(data["threadId"] == self.thread and not done)
                if kind == "turn/started":
                    stage[0] = "event_start"
                    require(not started)
                    current = data["turn"]["id"]
                    started = True
                elif kind == "turn/completed":
                    info = data["turn"]
                    stage[0] = server_error(info.get("error")) if info.get("error") else "completion"
                    require(started and info["status"] == "completed" and info.get("error") is None)
                    current, done = info["id"], True
                else:
                    stage[0] = "turn_order"
                    require(started)
                    current = data["turnId"]
                    if kind in ("item/started", "item/completed"):
                        item = data["item"]
                        stage[0] = "item_kind"
                        require(item["type"] in ("userMessage", "agentMessage", "reasoning"))
                        if (kind == "item/completed" and item["type"] == "agentMessage"
                                and item.get("phase") in (None, "final_answer")):
                            stage[0] = "two_finals"
                            require(result is None)
                            stage[0] = "formula"
                            result = parser(item["text"])
                            stage[0] = "turn_end"
            stage[0] = "turn_identity"
            if turn is None:
                turn = identity("turn", current)
                require(turn not in self.turns)
                self.turns.add(turn)
            require(turn == identity("turn", current))
            stage[0] = "turn_end" if result else "reading_turn"
            if done and seen:
                stage[0] = "no_formula"
                require(result is not None)
                return turn, result
        raise Stop()


def handle(owner, peer, opening, notify, launch, allow):
    receive = Lines(peer, owner, 512)
    peer.sendall(line([VERSION, "ready", allow]))
    initial = receive.receive(time.monotonic() + 30)
    require(set(initial) == {"nonce", "turns"} and type(initial["nonce"]) is str
            and re.fullmatch("[a-f0-9]{32}", initial["nonce"])
            and type(initial["turns"]) is int and 0 <= initial["turns"] <= MAX_TURNS
            and bool(allow) == (initial["turns"] > 0))
    key, rounds = initial["nonce"], initial["turns"]
    opening[0] = "spawn"
    child = launch()
    try:
        notify(b"P", str(child.pid).encode())
        opening[0] = "initialize"
        conv = Conversation(child, owner)
        thread = conv.start(opening, allow is True)
        peer.sendall(line([key, "thread", thread]))
        prior, stats, turn = None, [], None
        if rounds:
            opening[0] = "first_turn"
            start = receive.receive(time.monotonic() + 30)
            require(set(start) == {"nonce", "thread", "prior", "stats"}
                    and start["nonce"] == key and start["thread"] == thread)
            prior, stats = start["prior"], start["stats"]
        for number in range(1, rounds + 1):
            opening[0] = "turn"
            text = prompt(prior, stats, number)
            turn, prior = conv.answer(text, opening)
            peer.sendall(line([key, "reply", number, thread, turn, identity_text(text), prior]))
            opening[0] = "review"
            response = receive.receive(time.monotonic() + 60)
            require(set(response) == {"turn", "stats"} and response["turn"] == turn)
            stats = response["stats"]
            if stats is None:
                break
            require(prior != "HOLD" and number < rounds)
        opening[0] = "finish"
        child.stdin.close()
        require(child.wait(timeout=8) == 0)
        peer.sendall(line([key, "closed", thread, conv.count, conv.reconnecting, conv.tokens]))
        notify(b"O", b"Drawing peer completed.\n")
        notify(b"X", b"0 0")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        child.stdin.close()
        child.stdout.close()


def identity_text(text):
    return hashlib.sha256(text.encode("ascii")).hexdigest()


def launch(offline=False):
    args = [CLI, "--no-daemon"]
    env = dict(os.environ, TOKIO_WORKER_THREADS="1")
    if offline:
        # A fresh, empty home. Only the fixed VM-local HTTP fixture.
        home = "/tmp/index-" + os.urandom(8).hex()
        os.mkdir(home, 0o700)
        env = dict(PATH="/usr/bin:/bin", CODEX_HOME=home, HOME=home, TOKIO_WORKER_THREADS="1")
        args.extend(["-c", 'model="gpt-5.1"', "-c", 'model_provider="fixture"', "-c",
                     'model_providers.fixture={name="fixture",wire_api="responses",'
                     'base_url="http://10.0.2.100:1458/v1",request_max_retries=0,stream_max_retries=0}'])
    return subprocess.Popen([*args, "app-server", "--listen", "stdio://"],
                            cwd="/", env=env, stdin=-1, stdout=-1, stderr=subprocess.DEVNULL,
                            bufsize=0)


# The live region is regenerated locally. Only the fixed functions below and
# their closed set of codecs can vary. No peer byte ever goes to compile().
UPDATE_VERSION = "kagiroi.peer.update.v1"
SNAPSHOTS = ("RAW", "Z1", "Z6", "Z9")
INCREMENTAL = ("NONE", "SPLICE", "DICTIONARY")
LIMIT = 65536
CHUNK = 3072


def image_id(data):
    return hashlib.sha256(data).hexdigest()


def packed(data, level, base=None):
    import zlib
    if base is None:
        return zlib.compress(data, level)
    c = zlib.compressobj(level, zdict=base[-32768:])
    return c.compress(data) + c.flush()


def expanded(data, base=None):
    import zlib
    c = zlib.decompressobj() if base is None else zlib.decompressobj(zdict=base[-32768:])
    result = c.decompress(data, LIMIT + 1)
    require(c.eof and not c.unconsumed_tail and not c.unused_data and 0 < len(result) <= LIMIT)
    return result


# BEGIN KAGIROI SEARCH
SEARCH = (1, 256)


def trial_module(original, policy):
    source = region(*policy)
    ns = {"difference": difference, "patched": patched,
          "expanded": expanded, "packed": packed}
    exec(compile(source, "trial-" + image_id(source), "exec"), ns)
    require(ns["DELIVERY"] == policy)
    return ns


def difference(base, data):
    common = min(len(base), len(data))
    left = 0
    while left + 256 <= common and base[left:left+256] == data[left:left+256]:
        left += 256
    while left < common and base[left] == data[left]:
        left += 1
    right = 0
    while right + 256 <= common-left:
        if base[len(base)-right-256:len(base)-right] != data[len(data)-right-256:len(data)-right]:
            break
        right += 256
    while right < common-left and base[-right-1] == data[-right-1]:
        right += 1
    return left.to_bytes(4, "big") + right.to_bytes(4, "big") + data[left:len(data)-right]
# END KAGIROI SEARCH


def patched(base, data):
    require(len(data) >= 8)
    left, right = int.from_bytes(data[:4], "big"), int.from_bytes(data[4:8], "big")
    require(left + right <= len(base) and left + right + len(data)-8 <= LIMIT)
    return base[:left] + data[8:] + base[len(base)-right:]


# BEGIN KAGIROI DELIVERY
DELIVERY = ("Z9", "SPLICE")


def encode_image(base, image):
    if base is not None:
        return difference(base, image)
    return packed(image, 9)


def decode_image(base, body):
    if base is not None:
        return patched(base, body)
    return expanded(body)
# END KAGIROI DELIVERY


def region(snapshot, reuse):
    # Static Python fragments only. Policy names are validated before formatting.
    require(snapshot in SNAPSHOTS and reuse in INCREMENTAL)
    level = {"RAW": 0, "Z1": 1, "Z6": 6, "Z9": 9}[snapshot]
    names = f'DELIVERY = ("{snapshot}", "{reuse}")\n'
    encode = "\n\ndef encode_image(base, image):\n"
    decode = "\n\ndef decode_image(base, body):\n"
    if reuse != "NONE":
        encode += "    if base is not None:\n        return "
        decode += "    if base is not None:\n        return "
        if reuse == "SPLICE":
            encode += "difference(base, image)\n"
            decode += "patched(base, body)\n"
        else:
            encode += "packed(image, 6, base)\n"
            decode += "expanded(body, base)\n"
    encode += f"    return packed(image, {level})\n" if level else "    return image\n"
    decode += "    return expanded(body)\n" if level else "    return body\n"
    return (names + encode + decode).encode("ascii")


def edition(original, policy):
    first = b"\n# BEGIN KAGIROI DELIVERY\n"
    last = b"# END KAGIROI DELIVERY\n"
    require(0 < len(original) <= LIMIT and original.count(first) == original.count(last) == 1)
    left = original.index(first) + len(first)
    right = original.index(last)
    require(left < right)
    new = original[:left] + region(*policy) + original[right:]
    require(len(new) <= LIMIT)
    return new


def next_policy(policy, phase, choice):
    if phase == "snapshot" and choice in SNAPSHOTS:
        return choice, policy[1]
    if phase == "increment" and choice in INCREMENTAL:
        return policy[0], choice
    return None


def update_prompt(phase, policy, measurements):
    intro = ("Kagiroi is updating the running service that receives its own next revision. "
             "Prioritize fewer transfer bytes and no extra packets. No tools, no files. ")
    history = "".join(f"{name} used {old} then {new} wire bytes on identical source. "
                      for name, old, new in measurements)
    if phase == "snapshot":
        task = ("Choose the full Python source transfer codec. No base image. "
                "RAW is uncompressed. Z1, Z6, Z9 are zlib levels. Current " + policy[0] +
                ". Reply only Z1, Z6, Z9 or HOLD.")
    elif phase == "increment":
        task = ("For the next revision, the exact old source is in memory. Only a small contiguous "
                "function region changes. SPLICE reuses a common prefix and suffix and sends the middle. "
                "DICTIONARY compresses with the old source. Current " + policy[1] +
                ". Reply only SPLICE, DICTIONARY or HOLD.")
    else:
        require(phase == "review")
        task = ("Every measured transfer reconstructed the exact module. "
                "Reply only KEEP to recommend the measured changes or HOLD to defer.")
    return intro + history + task


def parse_update(text):
    require(type(text) is str)
    word = text.strip().strip(chr(96)).strip() if len(text) < 64 else ""
    return word if word in (*SNAPSHOTS[1:], *INCREMENTAL[1:], "HOLD", "KEEP") else "INVALID"


def packet_lines(body):
    import base64
    require(0 < len(body) <= LIMIT+512)
    return [dict(i=i//CHUNK, data=base64.b64encode(body[i:i+CHUNK]).decode("ascii"))
            for i in range(0, len(body), CHUNK)]


def packet_cost(body):
    rows = packet_lines(body)
    return [sum(len(line(row)) for row in rows), len(rows)]


# A second, disjoint replacement region improves the *search* for the next
# delivery. The offline experiment never compiles bytes received from a peer.
EVOLUTION = "kagiroi.peer.evolution.v2"
LEVELS = (0, 64, 256, 1024)
TASK_NS = 3_000_000_000
SOLUTIONS = (("Z9", "SPLICE"), ("Z9", "DICTIONARY"), ("Z1", "NONE"), ("Z9", "NONE"))


def check_strategy(value):
    require(type(value) is tuple and len(value) == 2 and all(type(v) is int for v in value)
            and value[0] in (0, 1) and value[1] in LEVELS)
    return value


def generate_search(strategy):
    """Emit Python for this revision, not a version-number dispatch table."""
    fragment, block = check_strategy(strategy)
    code = [f"SEARCH = ({fragment}, {block})", "", "", "def trial_module(original, policy):"]
    if fragment:
        # Only the two generated transfer functions differ between trials.
        # Always build the entire winning program before it can handle an update.
        code += ['    source = region(*policy)',
                 '    ns = {"difference": difference, "patched": patched,',
                 '          "expanded": expanded, "packed": packed}']
    else:
        code += ['    source = edition(original, policy)',
                 '    ns = {"__name__": "kagiroi.peer.trial"}']
    code += ['    exec(compile(source, "trial-" + image_id(source), "exec"), ns)',
             '    require(ns["DELIVERY"] == policy)', '    return ns', '', '',
             'def difference(base, data):', '    common = min(len(base), len(data))', '    left = 0']
    if block:
        code += [f'    while left + {block} <= common and base[left:left+{block}] == data[left:left+{block}]:',
                 f'        left += {block}']
    code += ['    while left < common and base[left] == data[left]:', '        left += 1', '    right = 0']
    if block:
        code += [f'    while right + {block} <= common-left:',
                 f'        if base[len(base)-right-{block}:len(base)-right] != data[len(data)-right-{block}:len(data)-right]:',
                 '            break', f'        right += {block}']
    code += ['    while right < common-left and base[-right-1] == data[-right-1]:',
             '        right += 1',
             '    return left.to_bytes(4, "big") + right.to_bytes(4, "big") + data[left:len(data)-right]']
    return ("\n".join(code)+"\n").encode("ascii")


def replacement(original, strategy):
    start = b"\n# BEGIN KAGIROI SEARCH\n"
    end = b"# END KAGIROI SEARCH\n"
    require(0 < len(original) <= LIMIT and original.count(start) == original.count(end) == 1)
    left, right = original.index(start) + len(start), original.index(end)
    require(left < right)
    target = original[:left] + generate_search(strategy) + original[right:]
    require(len(target) <= LIMIT)
    return target


def build_search(original, strategy):
    # Caller supplies a boot member plus bounded integers, never Python text.
    target = replacement(original, strategy)
    ns = {"__name__": "kagiroi.peer.search"}
    exec(compile(target, "search-" + image_id(target), "exec"), ns)
    require(ns["SEARCH"] == strategy)
    return target, ns


def update_inputs(template, seed, kind):
    """Fixed data-only edits. None of the challenge bytes goes to compile()."""
    require(type(kind) is int and 0 <= kind < 6 and type(seed) is str and re.fullmatch("[0-9a-f]{32}", seed))
    stamp = b"# revision " + seed.encode("ascii") + b"\n"
    chosen = SOLUTIONS[int(seed[:2], 16) % len(SOLUTIONS)]
    source = edition(template, chosen)
    if kind == 0:
        return template, source + stamp
    if kind == 1:
        return template, stamp + template
    if kind == 2:
        return template[:1000] + stamp + template[1000:], template
    if kind == 3:
        return template, template.replace(b"def patched(", stamp+b"def patched(", 1)
    if kind == 4:
        return template, stamp + source + stamp
    return None, source + stamp


def solve_update(original, base, target):
    """Generate, build, verify, rank and run an update for one new payload."""
    start = time.monotonic_ns()
    build_ns = scan_ns = 0
    best = None
    for i, policy in enumerate(SOLUTIONS):
        before = time.monotonic_ns()
        trial = trial_module(original, policy)
        build_ns += time.monotonic_ns() - before
        before = time.monotonic_ns()
        body = trial["encode_image"](base, target)
        if base is not None and policy[1] == "SPLICE":
            scan_ns += time.monotonic_ns() - before
        require(trial["decode_image"](base, body) == target)
        score = (*packet_cost(body), i)
        if best is None or score < best:
            best = score
    cost, frames, winner = best
    # No specialization here: a whole local successor has to build and run.
    image = edition(original, SOLUTIONS[winner])
    ns = {"__name__": "kagiroi.peer.solution"}
    exec(compile(image, "solution-" + image_id(image), "exec"), ns)
    body = ns["encode_image"](base, target)
    require(packet_cost(body) == [cost, frames] and ns["decode_image"](base, body) == target)
    solved = time.monotonic_ns() - start
    # A deliberately corrupted frame must never replace the last good image.
    recovery = time.monotonic_ns()
    damaged = body[:-1] + bytes([body[-1] ^ 1])
    try:
        invalid = ns["decode_image"](base, damaged)
    except Exception:
        invalid = None
    require(invalid != target)
    require(ns["decode_image"](base, body) == target)
    recovered = time.monotonic_ns() - recovery
    require(0 < solved and 0 <= recovered and solved + recovered <= TASK_NS)
    return [winner, cost, frames, image_id(image), image_id(body), solved, recovered, build_ns, scan_ns]


def evolve(original, seed):
    """Diagnose the costliest remaining operation and search one dimension."""
    base, target = update_inputs(replacement(original, (0, 0)), seed, 3)
    old = solve_update(original, base, target)
    fragment, block = SEARCH
    if not fragment and (block or old[7] >= old[8]):
        family = [(1, block)]
    elif not block:
        family = [(fragment, size) for size in LEVELS[1:]]
    else:
        family = []
    # The compiler optimization is assessed with full-program tests too.
    # Compare the measured stage when selecting a block size, avoiding noise
    # from compression of the unrelated snapshot. Holdout runs decide adoption.
    scores = []
    for candidate in family:
        image, child = build_search(original, candidate)
        result = child["solve_update"](image, base, target)
        require(result[:3] == old[:3] and result[4] == old[4])
        scores.append([list(candidate), result[7], result[8]])
    stage = 1 if family and family[0][0] != fragment else 2
    better = [s for s in scores if s[stage] < old[6+stage]]
    chosen = tuple(min(better, key=lambda s: s[stage])[0]) if better else SEARCH
    return [list(chosen), image_id(replacement(original, chosen)), old[7], old[8], stage, scores]


def sample_bytes(channel, nonce, index):
    """An inert, size-bounded pair of historical file contents, never code input."""
    import base64
    deadline = time.monotonic() + 90
    header = channel.receive(deadline)
    size = header.get("size")
    digest = header.get("sha")
    require(type(size) is int and 0 < size <= LIMIT and type(digest) is str)
    require(line(header) == line(dict(nonce=nonce, sample=index, size=size, sha=digest)))
    data = bytearray()
    for offset in range(0, size, CHUNK):
        item = channel.receive(deadline)
        require(set(item) == {"i", "data"} and type(item["i"]) is int and item["i"] == offset//CHUNK)
        block = base64.b64decode(item["data"], validate=True)
        require(len(block) == min(CHUNK, size-offset) and base64.b64encode(block).decode("ascii") == item["data"])
        data.extend(block)
    require(image_id(data) == digest)
    return bytes(data)


def evolution_session(boot_image, start, channel, peer, notify):
    """Only --guest-update-offline, on a disposable development disk."""
    nonce = start.get("nonce")
    require(type(nonce) is str and re.fullmatch("[0-9a-f]{32}", nonce))
    require(type(start.get("profile")) is list)
    profile = check_strategy(tuple(start["profile"]))
    require(replacement(boot_image, SEARCH) == boot_image)
    original, active = build_search(boot_image, profile)
    require(line(start) == line(dict(nonce=nonce, turns=0, study=EVOLUTION, profile=list(profile),
                                     approved=image_id(original))))
    def send(tag, *parts):
        data = line([nonce, tag, *parts])
        require(len(data) <= 512)
        peer.sendall(data)

    proposal = active["evolve"](original, nonce)
    send("proposal", list(profile), *proposal)
    # The verifier reveals independent inputs only after the proposal is fixed.
    ask = channel.receive(time.monotonic() + 60)
    challenge = ask.get("challenge")
    require(type(challenge) is str and re.fullmatch("[0-9a-f]{32}", challenge) and challenge != nonce)
    previous = ask.get("history")
    require(type(previous) is list and len(previous) <= 2
            and all(type(p) is list and check_strategy(tuple(p)) for p in previous))
    require(line(ask) == line(dict(nonce=nonce, challenge=challenge, history=previous, target=proposal[1])))
    profiles = [tuple(p) for p in previous] + [profile]
    if tuple(proposal[0]) != profile:
        profiles.append(tuple(proposal[0]))
    require(len(set(profiles)) == len(profiles) <= 3)
    modules = [(original, active) if p == profile else build_search(original, p) for p in profiles]
    inputs = [sample_bytes(channel, nonce, i) for i in range(12)]
    require(len(set(map(image_id, inputs))) == len(inputs))
    send("inputs", image_id(b"".join(bytes.fromhex(image_id(x)) for x in inputs)))
    # Every task is solved in both orders. No module sees a failed rival's answer.
    for number in range(12):
        index = number % 6
        base, target = inputs[index*2:index*2+2]
        order = list(range(len(modules)))
        if (number < 6) == bool(index % 2):
            order.reverse()
        for j in order:
            source, module = modules[j]
            row = module["solve_update"](source, base, target)
            send("solution", number, j, image_id(target), *row)
    send("finish", os.getpid(), image_id(original))
    notify(b"O", b"Search completed. Awaiting independent review. No account used.\n")
    notify(b"X", b"0 0")


class Running:
    """Trusted resident owner stays outside the two replaceable transfer functions."""
    def __init__(self, original):
        self.original = original
        self.epoch = 0
        self.stack = []
        self.history = []
        self.active = self.prepare(DELIVERY)
        require(self.active["image"] == original)

    def prepare(self, policy):
        require(type(policy) is tuple and len(policy) == 2 and all(type(x) is str for x in policy))
        local = edition(self.original, policy)
        # Rebuild from the boot-verified local program and a finite choice.
        # The reconstructed transmission is separately checked byte for byte.
        key = image_id(local)
        # The immutable conversation and prompt remain in the boot member.
        # The replacement region is exactly the one the cold trial compiled.
        ns = trial_module(self.original, policy)
        ns.update(Conversation=Conversation, update_prompt=update_prompt)
        require(ns["DELIVERY"] == policy)
        return dict(policy=policy, digest=key, image=local, code=ns)

    def switch(self, expected, slot):
        require(expected == self.epoch and slot["digest"] != self.active["digest"] and len(self.stack) < 2)
        self.stack.append(self.active)
        self.active = slot
        self.epoch += 1

    def restore(self, expected):
        require(expected == self.epoch and self.stack)
        self.active = self.stack.pop()
        self.epoch += 1

    def fetch(self, channel, nonce, step, purpose, worker, base, wanted):
        import base64
        deadline = time.monotonic() + 30
        header = channel.receive(deadline)
        parent = image_id(base) if base is not None else None
        size = header.get("size")
        require(type(size) is int and 0 < size <= LIMIT + 512)
        require(header == dict(nonce=nonce, step=step, purpose=purpose, by=worker["digest"],
                               epoch=self.epoch, parent=parent, target=image_id(wanted), size=size)
                and type(header["epoch"]) is int and type(header["step"]) is int)
        body = bytearray()
        for offset in range(0, size, CHUNK):
            row = channel.receive(deadline)
            require(set(row) == {"i", "data"} and type(row["i"]) is int and row["i"] == offset//CHUNK)
            block = base64.b64decode(row["data"], validate=True)
            require(len(block) == min(CHUNK, size-offset)
                    and base64.b64encode(block).decode("ascii") == row["data"])
            body.extend(block)
        body = bytes(body)
        module = worker["code"]
        # Exercise the active code, including its sender, on every handoff.
        rebuilt = module["decode_image"](base, body)
        require(rebuilt == wanted and module["decode_image"](base, module["encode_image"](base, rebuilt)) == wanted)
        return [purpose, self.epoch, worker["digest"], image_id(rebuilt), *packet_cost(body), image_id(body)]


def phase_word(phase, choice):
    if choice == "HOLD":
        return True
    if phase == "review":
        return choice == "KEEP"
    return choice in (SNAPSHOTS[1:] if phase == "snapshot" else INCREMENTAL[1:])


def update_exchange(session, conv, peer, channel, stage, nonce, thread, rounds):
    def send(*row):
        peer.sendall(line([nonce, *row]))

    def command(expected):
        actual = channel.receive(time.monotonic()+45)
        require(line(actual) == line(expected))

    def fetch(step, purpose, worker, base, image):
        stage[0] = "transfer"
        row = session.fetch(channel, nonce, step, purpose, worker, base, image)
        send("transfer", step, *row)
        return row

    def report(step, state):
        send(state, step, session.epoch, session.active["digest"], os.getpid())

    report(0, "live")
    phase, final = "snapshot", "PROBE" if not rounds else "HOLD"
    for number in range(1, rounds+1):
        stage[0] = "turn"
        active = session.active
        command(dict(nonce=nonce, number=number, thread=thread, phase=phase,
                     by=active["digest"], epoch=session.epoch))
        text = active["code"]["update_prompt"](phase, active["policy"], session.history)
        # The open App Server, outstanding session identity and usage counters
        # stay owned by the resident. Each revision handles the following turn.
        turn, word = active["code"]["Conversation"].answer(conv, text, stage, parse_update)
        send("proposal", number, thread, turn, identity_text(text), word, active["digest"])
        if word == "HOLD":
            break
        if not phase_word(phase, word):
            if number == rounds:
                break
            continue
        if phase == "review":
            final = word
            break

        stage[0] = "update"
        policy = next_policy(active["policy"], phase, word)
        wanted = edition(session.original, policy)
        base = active["image"] if phase == "increment" else None
        old = fetch(number, "receive", active, base, wanted)
        trial = session.prepare(policy)
        new = fetch(number, "compare", trial, base, wanted)
        session.history.append([word, old[4], new[4]])
        improved = old[4] > new[4] and new[5] <= old[5] and trial["digest"] != active["digest"]
        stage[0] = "activate"
        command(dict(nonce=nonce, turn=turn, epoch=session.epoch, expected=active["digest"],
                     candidate=trial["digest"], apply=improved))
        if improved:
            session.switch(session.epoch, trial)
        report(number, "live" if improved else "held")
        phase = "increment" if phase == "snapshot" else "review"

    best = session.active["digest"]
    send("judgment", conv.count, final, best)
    # Require a real transfer in the reverse direction before leaving the
    # process. Each live decoder receives its immediate predecessor.
    while session.stack:
        target = session.stack[-1]
        number = session.epoch + 1
        fetch(number, "return", session.active, session.active["image"], target["image"])
        stage[0] = "restore"
        command(dict(nonce=nonce, epoch=session.epoch, restore=target["digest"]))
        session.restore(session.epoch)
        report(number, "restored")
    require(session.active["image"] == session.original)
    fetch(0, "verify", session.active, None, session.original)
    fetch(0, "reuse", session.active, session.original, session.original)
    report(0, "confirmed")


def update_handle(owner, peer, stage, notify, launcher, mode, original):
    session = Running(original)
    channel = Lines(peer, owner, 4608)
    peer.sendall(line([UPDATE_VERSION, "ready", mode, session.active["digest"], os.getpid()]))
    start = channel.receive(time.monotonic()+30)
    if mode == "fixture" and start.get("study") == EVOLUTION:
        stage[0] = "update"
        return evolution_session(original, start, channel, peer, notify)
    nonce, rounds = start["nonce"], start["turns"]
    require(set(start) == {"nonce", "turns"} and type(nonce) is str and re.fullmatch("[a-f0-9]{32}", nonce)
            and type(rounds) is int and 0 <= rounds <= MAX_TURNS
            and ((mode == "probe" and rounds == 0) or (mode in ("fixture","online") and rounds >= 3)))
    stage[0] = "spawn"
    child = launcher()
    try:
        notify(b"P", str(child.pid).encode())
        stage[0] = "initialize"
        conv = Conversation(child, owner)
        thread = conv.start(stage, online=mode == "online", updating=True)
        peer.sendall(line([nonce, "thread", thread]))
        update_exchange(session, conv, peer, channel, stage, nonce, thread, rounds)
        stage[0] = "finish"
        child.stdin.close()
        require(child.wait(timeout=10) == 0)
        peer.sendall(line([nonce, "closed", thread, conv.count, conv.reconnecting, conv.tokens]))
        notify(b"O", b"Update session complete. Original revision restored.\n")
        notify(b"X", b"0 0")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        child.stdin.close()
        child.stdout.close()


def main():
    require(len(sys.argv) == 4 and sys.argv[1:3] == [CHANNEL, "=" + CLI]
            and sys.argv[3] in ("=--guest-index", "=--guest-index-probe", "=--guest-index-offline",
                                "=--guest-update", "=--guest-update-probe", "=--guest-update-offline")
            and re.fullmatch("[0-9a-f]{64}", os.environ["KAGIROI_CODEX_RUN_SHA256"]))
    updating = sys.argv[3].startswith("=--guest-update")
    offline = sys.argv[3].endswith("-offline")
    mode = "fixture" if offline else "probe" if sys.argv[3].endswith("-probe") else "online"
    version = UPDATE_VERSION if updating else VERSION
    allow = "fixture" if offline else sys.argv[3] == "=--guest-index"
    owner = _socket.socket(1, 1)
    owner.connect(CHANNEL)

    def notify(kind, data):
        owner.sendall(kind + len(data).to_bytes(2, "big") + data)

    peer = _socket.socket(2, 1)
    stage = ["connect"]
    try:
        peer.settimeout(15)
        peer.connect(ADDRESS)
        peer.settimeout(None)
        stage[0] = "handshake"
        if updating:
            update_handle(owner, peer, stage, notify, lambda: launch(offline), mode, SYSTEM_IMAGE)
        else:
            handle(owner, peer, stage, notify, lambda: launch(offline), allow)
        return 0
    except Exception:
        # Neither exception data nor server diagnostics leave the guest.
        try:
            peer.sendall(line([version, "stopped", stage[0]]))
        except OSError:
            pass
        notify(b"E", ("Codex peer stopped at " + stage[0]).encode())
        return 1
    finally:
        peer.close()
        owner.close()


if __name__ == "__main__":
    sys.exit(main())
