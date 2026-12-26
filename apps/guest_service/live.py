#!/usr/bin/python3.11
"""Compare pure implementations in a running guest. No code or paths from stdin."""
import hashlib
import json
import os
import runpy
import select
import sys
import time


class PairedTrial:
    """The caller owns both implementations and supplies a side-effect-free probe."""
    PAIRS = 40
    WARMUP = 4

    def __init__(self, active, candidate, expected):
        self.workers = active, candidate
        self.expected = expected
        self.samples = [], []
        self.index = -self.WARMUP
        self.deadline = time.monotonic() + 3

    def step(self, probe):
        if self.index >= self.PAIRS:
            raise ValueError("comparison already complete")
        # Alternate order to share wake-up and scheduler effects.
        for i in ((0, 1) if self.index % 2 == 0 else (1, 0)):
            if time.monotonic() >= self.deadline:
                raise RuntimeError("comparison timed out")
            worker = self.workers[i]
            start = time.monotonic_ns()
            answer = probe(worker)
            elapsed = time.monotonic_ns() - start
            if type(answer) is not type(self.expected) or answer != self.expected or elapsed <= 0:
                raise RuntimeError("invalid comparison sample")
            if self.index >= 0:
                self.samples[i].append(elapsed)
        if time.monotonic() >= self.deadline:
            raise RuntimeError("comparison timed out")
        self.index += 1
        return self.index == self.PAIRS

    def result(self):
        if any(len(s) != self.PAIRS for s in self.samples):
            raise ValueError("incomplete comparison")
        wins = sum(b < a for a, b in zip(*self.samples))
        times = []
        for samples in self.samples:
            ordered = sorted(samples)
            mid = len(ordered) // 2
            median = (ordered[mid - 1] + ordered[mid]) / 2
            p95 = ordered[(95 * len(ordered) + 99) // 100 - 1]
            times.append((median, p95))
        faster = (wins * 4 >= self.PAIRS * 3 and times[1][0] <= times[0][0] * 0.95
                  and times[1][1] <= times[0][1])
        return times, wins, faster


def text_engines(recipe, operation):
    """Both strategies handle exactly the same ordered UTF-8 records."""
    def reduce(values):
        if recipe["reduce"] == "sum":
            return sum(values)
        if recipe["reduce"] == "max":
            return max(values, default=None)
        return values

    def direct(items):
        return reduce([operation(item.encode("utf-8")) for item in items])

    def unique(items):
        # Only within one call. No cross-request cache of user data.
        by_text = {x: operation(x.encode("utf-8")) for x in dict.fromkeys(items)}
        return reduce([by_text[x] for x in items])

    return {"direct": direct, "unique": unique}


class LiveOperation:
    """One owner for interchangeable pure functions over immutable input."""
    def __init__(self, engines):
        self.engines = dict(engines)
        self.active, self.other = self.engines
        self.previous = self.pending = None
        self.trial = self.items = None
        self.watching = False
        self.generation = 0
        self.requests = 0

    def observed(self, answer):
        return answer

    def run(self, items):
        answer = self.engines[self.active](items)
        self.accept(items, answer)
        return answer

    def accept(self, items, answer):
        self.requests += 1
        if self.watching:
            self.watching = False
            self.generation += 1
            self.trial = PairedTrial(self.active, self.other, self.observed(answer))
            self.items = items

    def step(self):
        trial = self.trial
        if not trial or trial.workers != (self.active, self.other):
            raise ValueError("no matching comparison")
        try:
            if not trial.step(lambda name: self.observed(self.engines[name](self.items))):
                return None
            times, wins, faster = trial.result()
        except Exception:
            self.trial = self.items = None
            raise
        # Retain no sample input or answer between trials.
        self.trial = self.items = None
        self.pending = self.generation
        return dict(candidate=self.other, generation=self.generation, wins=wins,
                    pairs=trial.PAIRS, median_ns=[v[0] for v in times],
                    p95_ns=[v[1] for v in times], suggest="apply" if faster else "keep")

    def _switch(self):
        self.active, self.other = self.other, self.active

    def control(self, verb, arg):
        busy = self.trial is not None or self.pending is not None or self.watching
        if verb == "watch" and not arg and not busy:
            self.watching = True
        elif verb == "discard" and not arg and busy:
            self.trial = self.items = self.pending = None
            self.watching = False
        elif verb == "apply" and self.pending is not None and arg == str(self.pending):
            self._switch()
            self.previous = self.other
            self.pending = None
        elif verb == "undo" and not arg and self.previous is not None and not busy:
            self._switch()
            self.previous = None
        elif verb != "status" or arg:
            raise ValueError("check the command and staged generation")
        return dict(active=self.active, previous=self.previous, watch=self.watching,
                    pending="measuring" if self.trial else self.pending, requests=self.requests)


class DrawingOperation(LiveOperation):
    def __init__(self, index, minimum=None, basis="sheets"):
        self.index = index
        self.pages = ()
        policy = {"min_eighths": minimum, "basis": basis} if minimum is not None else None
        super().__init__({"full": lambda data: index.evaluate(data[0], ()),
                          "adaptive" if policy else "reuse": lambda data: index.evaluate(*data, policy)})

    def observed(self, answer):
        # Compare every canonical posting, not just a count or a checksum.
        return answer[0]

    def run(self, items):
        old = self.pages
        pages, reused, method = super().run((self.index.parse(items), old))
        self.pages = pages
        names = {p.name for p in pages}
        return dict(method=method, rebuilt=sorted(names.difference(reused)), reused=list(reused),
                    removed=[p.name for p in old if p.name not in names],
                    index_bytes=self.index.size(pages))

    def control(self, verb, arg):
        if verb == "find":
            return dict(matches=self.index.find(self.pages, json.loads(arg)))
        if verb == "forget" and not arg:
            if self.trial or self.pending or self.watching:
                super().control("discard", "")
            self.pages = ()
            return dict(index_bytes=0)
        return super().control(verb, arg)


class _Priority:
    """Compare unreduced positive ratios exactly. No persisted score or floats."""
    __slots__ = ("numerator", "denominator")

    def __init__(self, numerator, denominator):
        self.numerator = numerator
        self.denominator = denominator

    def __lt__(self, other):
        return self.numerator * other.denominator < other.numerator * self.denominator


class KeepRule:
    """Pure page priority. Exact positive arithmetic over at most eight operands."""
    def __init__(self, text):
        if not isinstance(text, str) or not 1 <= len(text) <= 15:
            raise ValueError("expected a short retention expression")
        depth = 0
        for op in text:
            if op in "RBA123456789":
                depth += 1
            elif op in "+*/" and depth >= 2:
                depth -= 1
            else:
                raise ValueError("invalid retention expression")
        if depth != 1 or not set(text).intersection("RBA"):
            raise ValueError("expected one page score")
        self.text = text

    def score(self, rows, size, age):
        # The largest leaf is 2^16. Each product or quotient adds the
        # operand bit bounds and each sum adds at most one further bit.
        # Eight leaves and seven operators need no intermediate reduction.
        rows = max(1, rows)
        stack = []
        for c in self.text:
            if c not in "+*/":
                value = rows if c == "R" else size if c == "B" else age if c == "A" else int(c)
                stack.append((value, 1))
                continue
            p, q = stack.pop()
            x, y = stack.pop()
            if c == "+":
                stack.append((x * q + p * y, y * q))
            elif c == "*":
                stack.append((x * p, y * q))
            else:
                stack.append((x * q, y * p))
        return _Priority(*stack[0])

    def choose(self, index, budget, pages, sheets, ages):
        if type(budget) is not int or not 0 <= budget <= index.MAX_BYTES:
            raise ValueError("invalid posting budget")
        if index.size(pages) <= budget:
            return pages
        scored = []
        for p, (name, labels) in zip(pages, sheets, strict=True):
            if p.name != name:
                raise ValueError("unexpected page ordering")
            size = index.size((p,))
            if size <= budget:
                scored.append((self.score(len(labels), size, ages[name]), size, p))
        keep = set()
        for _, size, page in sorted(scored, key=lambda row: row[0], reverse=True):
            if size <= budget:
                budget -= size
                keep.add(page.name)
        return tuple(p for p in pages if p.name in keep)


def redraw(nonce, number):
    """A revision set with a shared drawing template and an active group of sheets.

    Sheet order is independent of edit history. One edit in six transfers
    activity to the previously stable group. The rule never sees this flag.
    """
    sheets, ages, edits = [], {}, []
    count = 8 + nonce[0] % 5
    size = 20 + nonce[1] % 17
    terms = ("護岸 Ｂ１", "ｶﾞｽ φ５０", "倉庫 Ｘ", "上弦材 11㎜", "桟橋 M８")
    active = set(sorted(range(count), key=lambda i: nonce[i+2])[:count // 2])
    for i in range(count):
        salt = hashlib.sha256(nonce + bytes([i])).digest()
        name = f"s{i:02d}"
        ages[name] = (1 + salt[0] % 2) if i in active else (5 + salt[0] % 4)
        term = terms[nonce[15] % len(terms)]
        labels = [f"{term} {i:02d}-{row:02d}" for row in range(size + salt[1] % 4)]
        sheets.append([name, *labels])
        changed = labels.copy()
        editing = (i in active) != (number % 6 == 5)
        if salt[2] % 100 < (90 if editing else 10):
            changed[salt[3] % len(labels)] = f"変更 {term} {salt[4]:02x}"
        edits.append([name, *changed])
    return sheets, edits, ages, (25, 40, 55)[(number + nonce[16]) % 3]


# A single reviewed, opt-in rule. It is never substituted for the default.
REVIEWED_REDRAW = None


def redraw_rule(source):
    if source == "@redraw":
        if REVIEWED_REDRAW is None:
            raise ValueError("no reviewed redraw rule")
        source = REVIEWED_REDRAW
    return KeepRule(source).text


def review_redraw(tools, source, seed):
    """Six public synthetic revisions, independently replayable from one 4 KiB record."""
    import base64
    import struct
    import unicodedata
    if not (len(seed) == 32 and all(c in "0123456789abcdef" for c in seed)):
        raise ValueError("expected a new 128-bit experiment id")
    expression = redraw_rule(source)
    index = tools["SheetIndex"]()
    timings = bytearray()
    facts = []
    def seal(x):
        raw = json.dumps(x, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode()
        return "sha256:" + hashlib.sha256(raw).hexdigest()

    for i in range(6):
        token = hashlib.sha256(bytes.fromhex(seed) + i.to_bytes(2, "big")).digest()
        case = redraw(token, i)
        old, edits, ages, capacity = case
        before, after = index.parse(old), index.parse(edits)
        whole = index.build(before)[0]
        current = index.build(after)[0]
        budget = index.size(whole) * capacity // 100
        op = BudgetDrawing(index, budget, expression)
        for edition in range(8):
            items = [[name, *labels] if 8 - edition <= ages[name]
                     else [name, f"previous {edition}", *labels[1:]] for name, labels in before]
            op.run(items)
        if op.ages != ages or op.sheets != before:
            raise ValueError("edit history changed")
        outcomes = []
        for rule in op.rules.values():
            selected = rule.choose(index, budget, whole, before, ages)
            pages, hits = index.build(after, selected)
            if pages != current or index.size(selected) > budget:
                raise ValueError("inconsistent index")
            outcomes.append(dict(retained_bytes=index.size(selected),
                                 saved_rows=sum(len(labels) for name, labels in after if name in hits),
                                 selection=seal([p.name for p in selected])))
        facts.append(dict(edit=seal(case), budget_bytes=budget, outcomes=outcomes,
                          postings=seal([(p.name, p.seal) for p in current])))
        op.control("watch", "")
        op.run(edits)
        trial = op.trial
        while op.step() is None:
            pass
        for times in trial.samples:
            timings.extend(struct.pack("<40I", *times))
        # Test the actual switch and recovery on this disposable object,
        # regardless of the timing result. Do not promote or touch user data.
        old_pages = op.pages
        for verb, number, active in (("apply", "1", "proposal"), ("undo", "", "density")):
            state = op.control(verb, number)
            if (state["active"] != active or state["retained_bytes"] > budget
                    or index.build(op.sheets, op.pages)[0] != current):
                raise ValueError("switch changed the result")
        if op.pages != old_pages or op.control("forget", "")["retained_bytes"] != 0:
            raise ValueError("failed to restore or release pages")
    runtime = dict(python=sys.version, unicode=unicodedata.unidata_version, context=index.context)
    return dict(schema="kagiroi.drawing.revision_sample.v2", seed=seed, expression=expression, runtime=runtime,
                builtin=source == "@redraw", count=len(facts), content=seal(facts),
                times_le32=base64.b64encode(timings).decode("ascii"), role="diagnostic_fallback",
                release_proof=False, acceptance_eligible=False, direct_merge=False)


class BudgetDrawing(LiveOperation):
    """Cap retained postings only. Queries can reconstruct any omitted page.

    Keep the validated input and bounded edit streaks separately. A comparison
    uses an immutable temporary example, dropped on completion or cancellation.
    """
    BASELINE = "RB/"

    def __init__(self, index, budget, expression):
        if type(budget) is not int or not 1 <= budget <= index.MAX_BYTES:
            raise ValueError("posting budget must be 1..65536 bytes")
        if expression == self.BASELINE:
            raise ValueError("candidate is identical to the current rule")
        self.index, self.budget = index, budget
        self.rules = {"density": KeepRule(self.BASELINE), "proposal": KeepRule(expression)}
        self.pages, self.sheets, self.ages = (), (), {}

        def replay(rule):
            def probe(sample):
                # Charge the choice itself and the next rebuild. Both workers
                # start with the same complete prior edition and no saved answer.
                before, ages, whole, current = sample
                chosen = rule.choose(index, budget, whole, before, ages)
                return index.build(current, chosen)[0]
            return probe
        super().__init__({key: replay(rule) for key, rule in self.rules.items()})

    def run(self, items):
        current = self.index.parse(items)
        pages, hits = self.index.build(current, self.pages)
        old = dict(self.sheets)
        ages = {name: min(8, self.ages[name] + 1) if old.get(name) == labels else 1
                for name, labels in current}
        kept = self.rules[self.active].choose(self.index, self.budget, pages, current, ages)
        sample = None
        if self.watching:
            whole, _ = self.index.build(self.sheets)
            sample = self.sheets, self.ages, whole, current
        elif self.pending is not None or self.trial:
            # A measured change of input is specific to two adjacent editions.
            super().control("discard", "")
        self.accept(sample, pages)
        self.sheets, self.pages, self.ages = current, kept, ages
        return dict(reused=list(hits), retained=[p.name for p in kept],
                    rebuilt=[name for name, _ in current if name not in hits],
                    retained_bytes=self.index.size(kept), budget_bytes=self.budget)

    def _switch(self):
        # Refill before changing policy. A failed reconstruction must leave
        # the prior generation, controls and retained pages intact.
        whole, _ = self.index.build(self.sheets, self.pages)
        self.pages = self.rules[self.other].choose(
            self.index, self.budget, whole, self.sheets, self.ages)
        super()._switch()

    def control(self, verb, arg):
        if verb == "find":
            whole, _ = self.index.build(self.sheets, self.pages)
            return dict(matches=self.index.find(whole, json.loads(arg)))
        if verb == "forget" and not arg:
            if self.watching or self.pending is not None or self.trial:
                super().control("discard", "")
            self.pages, self.sheets, self.ages = (), (), {}
            return dict(retained_bytes=0)
        if verb == "watch" and not self.sheets:
            raise ValueError("index a prior edition first")
        status = super().control(verb, arg)
        return dict(**status, rule=self.rules[self.active].text, budget_bytes=self.budget,
                    retained_bytes=self.index.size(self.pages))


HELP = ("make NAME INSTRUCTION | watch NAME | run NAME [\"text\",...]\n"
        "make NAME bounded drawing index POSTING_BYTES EXPRESSION\n"
        "make NAME drawing index | run NAME [[\"A\",\"text\"]] | find NAME \"term\" | forget NAME\n"
        "status NAME | apply NAME N | undo NAME | discard NAME | quit")
LIMIT = 16384


class Session:
    def __init__(self, tools):
        self.tools = tools
        self.operations = {}

    def command(self, line):
        verb, _, rest = line.partition(" ")
        key, _, arg = rest.partition(" ")
        self.tools["check_name"](key)
        if verb == "make":
            if key in self.operations or len(self.operations) >= 16:
                raise ValueError("duplicate name or tool limit reached")
            if arg.startswith("bounded drawing index "):
                limit, _, source = arg.removeprefix("bounded drawing index ").partition(" ")
                if not (limit.isascii() and limit.isdecimal() and len(limit) <= 5):
                    raise ValueError("invalid posting budget")
                index = self.tools["SheetIndex"]()
                source = redraw_rule(source)
                op = BudgetDrawing(index, int(limit), source)
                self.operations[key] = op
                return dict(tool=key, recipe=index.SCHEMA, budget_bytes=op.budget,
                            active=op.BASELINE, candidate=source)
            adaptive = "adaptive drawing index"
            if arg in ("drawing index", adaptive) or arg.startswith(adaptive + " "):
                cutoff = None
                basis = "sheets"
                if arg.startswith(adaptive):
                    cutoff = "4/8" if arg == adaptive else arg[len(adaptive) + 1:]
                    if cutoff.endswith(" rows"):
                        cutoff, basis = cutoff[:-5], "rows"
                    if cutoff not in {f"{i}/8" for i in range(1, 9)}:
                        raise ValueError("use adaptive drawing index with a minimum from 1/8 to 8/8")
                index = self.tools["SheetIndex"]()
                op = DrawingOperation(index, int(cutoff[0]) if cutoff else None, basis)
                self.operations[key] = op
                return dict(tool=key, recipe=index.SCHEMA, candidate=op.other, minimum=cutoff, basis=basis)
            recipe = self.tools["make_tool"](arg)
            engines = text_engines(recipe, self.tools["baseline"](recipe["operation"]))
            self.operations[key] = LiveOperation(engines)
            return dict(tool=key, recipe=recipe)
        op = self.operations.get(key)
        if op is None:
            raise ValueError("unknown tool")
        if verb == "run":
            items = json.loads(arg)
            if isinstance(op, (DrawingOperation, BudgetDrawing)):
                return dict(tool=key, active=op.active, **op.run(items))
            if (not isinstance(items, list) or len(items) > 256
                    or not all(type(x) is str for x in items)):
                raise ValueError("expected up to 256 strings")
            return dict(tool=key, active=op.active, value=op.run(tuple(items)))
        return dict(tool=key, **op.control(verb, arg))

    def advance(self, say):
        for key, op in self.operations.items():
            if op.trial:
                try:
                    report = op.step()
                except (ValueError, RuntimeError, OSError, ArithmeticError):
                    say(dict(tool=key, rejected=True, active=op.active))
                else:
                    if report:
                        say(dict(tool=key, active=op.active, **report))


def terminal(tools):
    def say(value):
        print(tools["line"](value), flush=True)

    session = Session(tools)
    poll = select.poll()
    poll.register(0, select.POLLIN)
    buf = b""
    print(HELP, flush=True)
    while True:
        session.advance(say)
        busy = any(op.trial for op in session.operations.values())
        if not poll.poll(0 if busy else -1):
            continue
        chunk = os.read(0, 4096)
        if not chunk:
            return 0
        buf += chunk
        while b"\n" in buf:
            raw, buf = buf.split(b"\n", 1)
            if len(raw) > LIMIT:
                return 1
            if raw == b"quit":
                return 0
            if raw == b"help":
                print(HELP, flush=True)
                continue
            try:
                say(session.command(raw.decode("utf-8")))
            except (ValueError, TypeError, RecursionError) as error:
                say(dict(refused=str(error)[:120]))
        if len(buf) > LIMIT:
            return 1


if __name__ == "__main__":
    companion = "tools.py" if __file__.endswith(".py") else "kagiroi-tools"
    directory = os.path.dirname(os.path.realpath(__file__))
    tools = runpy.run_path(os.path.join(directory, companion))
    if len(sys.argv) == 4 and sys.argv[1] == "--review-redraw":
        print(tools["line"](review_redraw(tools, *sys.argv[2:])))
    elif sys.argv[1:]:
        sys.exit("use kagiroi-live or --review-redraw RULE NONCE")
    else:
        sys.exit(terminal(tools))
