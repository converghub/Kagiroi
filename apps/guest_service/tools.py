#!/usr/bin/python3.11
"""Named, reusable text tools and the StorageOS session of kagiroi-service."""
import argparse
from collections import namedtuple
import ctypes
import hashlib
import json
import os
import re
import statistics
import sys
import time
import unicodedata
import zlib

STATE_SCHEMA = "kagiroi.job.v1"
TOOL_SCHEMA = "kagiroi.text_tool.v1"
TOOL = "/usr/bin/kagiroi-tools"
MAX_RECORD = 4000
MISSING = object()


def line(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=True, allow_nan=False, separators=(",", ":"))


def digest(value):
    return hashlib.sha256(line(value).encode("ascii")).hexdigest()


class StoreError(RuntimeError):
    pass


class Storage:
    """Only the two names explicitly selected in Dawn are reachable over these pipes."""
    def exchange(self, request):
        print(request, flush=True)
        answer = sys.stdin.buffer.readline(MAX_RECORD + 4)
        if not answer.endswith(b"\n"):
            raise StoreError("storage connection lost")
        if answer == b"-\n":
            return MISSING
        if not answer.startswith(b"+"):
            raise StoreError("storage operation unconfirmed")
        return answer[1:-1]

    def read(self, slot):
        body = self.exchange(slot + "?")
        return MISSING if body is MISSING else json.loads(body)

    def write(self, slot, value):
        body = line(value)
        if len(body) > MAX_RECORD:
            raise StoreError("job no longer fits its StorageOS file")
        if self.exchange(slot + "=" + body) != b"":
            raise StoreError("storage did not confirm the save")


def check_name(name):
    if not re.fullmatch(r"[a-zA-Z0-9_-]{1,48}", name):
        raise ValueError("use 1 to 48 letters, digits, '_' or '-' for a name")
    return name


# Immutable pages let a comparison keep the *preceding* edition, even as
# foreground requests publish newer editions. No persistent cache is read.
Page = namedtuple("Page", "name source postings seal")


class SheetIndex:
    """Index already extracted drawing annotations, preserving sheet and row."""
    MAX_BYTES = 65536
    MAX_SHEETS = 32
    MAX_ROWS = 512
    SCHEMA = "kagiroi.sheet-index.v1"

    def __init__(self):
        try:
            with open(__file__, "rb") as stream:
                source = hashlib.sha256(stream.read()).hexdigest()
        except OSError:
            self.context = None  # Unknown implementation. Always rebuild.
        else:
            self.context = digest([self.SCHEMA, "NFKC+casefold+whitespace",
                                   unicodedata.unidata_version, sys.version, source])

    def parse(self, data):
        if not isinstance(data, list) or len(data) > self.MAX_SHEETS:
            raise ValueError("expected a list of up to 32 drawings")
        sheets = {}
        rows = size = 0
        for sheet in data:
            if (not isinstance(sheet, list) or not sheet
                    or not all(isinstance(field, str) for field in sheet)):
                raise ValueError("expected [sheet-id, annotation, ...]")
            name = check_name(sheet[0])
            if name in sheets:
                raise ValueError("duplicate sheet")
            labels = tuple(sheet[1:])
            rows += len(labels)
            size += sum(len(label.encode("utf-8")) for label in labels)
            if rows > self.MAX_ROWS or size > self.MAX_BYTES:
                raise ValueError("annotation limit exceeded")
            sheets[name] = labels
        return tuple(sorted(sheets.items()))

    @staticmethod
    def words(text):
        return unicodedata.normalize("NFKC", text).casefold().split()

    def page(self, name, labels, source):
        postings = {}
        for row, label in enumerate(labels, 1):
            for term in set(self.words(label)):
                postings.setdefault(term, []).append(row)
        body = line(postings).encode("ascii")
        return Page(name, source, body, self.seal(source, body))

    @staticmethod
    def seal(source, body):
        return hashlib.sha256(source.encode("ascii") + body).hexdigest()

    @staticmethod
    def size(pages):
        return sum(len(p.name) + len(p.source) + len(p.postings) + len(p.seal) for p in pages)

    def build(self, sheets, previous=()):
        return self.evaluate(sheets, previous)[:2]

    def evaluate(self, sheets, previous, policy=None):
        """Use actual page identities. No advance count of edits is required."""
        old = {p.name: p for p in previous} if self.context else {}
        candidates = []
        unchanged = 0
        by_rows = policy is not None and policy.get("basis") == "rows"
        total = 0 if by_rows else len(old)
        for name, labels in sheets:
            source = digest([self.context, name, labels])
            p = old.get(name)
            # Rebuilding visits the current rows. A removed page has no rows
            # left to index. Even an empty page has one unit of setup work.
            weight = max(1, len(labels)) if by_rows else 1
            if by_rows or p is None:
                total += weight
            if p is not None and p.source == source and self.seal(source, p.postings) == p.seal:
                unchanged += weight
            else:
                p = None
            candidates.append((name, labels, source, p))
        # An exact lower bound, not a rounded percentage. Missing knowledge
        # about a page must never count toward meeting the threshold.
        reuse = unchanged > 0
        if policy is not None:
            minimum = policy["min_eighths"]
            reuse = (reuse and policy.get("basis", "sheets") in ("sheets", "rows")
                     and type(minimum) is int and 1 <= minimum <= 8
                     and unchanged * 8 >= minimum * total)
        choice = "reuse" if reuse else "full"
        pages = []
        reused = []
        for name, labels, source, p in candidates:
            if p and choice == "reuse":
                pages.append(p)
                reused.append(name)
            else:
                pages.append(self.page(name, labels, source))
        if self.size(pages) > self.MAX_BYTES:
            raise ValueError("index exceeds 64 KiB")
        return tuple(pages), tuple(reused), choice

    def find(self, pages, query):
        if not isinstance(query, str) or len(terms := self.words(query)) != 1:
            raise ValueError("expected one quoted search term")
        matches = {}
        for p in pages:
            if self.seal(p.source, p.postings) != p.seal:
                raise ValueError("damaged index")
            rows = json.loads(p.postings).get(terms[0])
            if rows:
                matches[p.name] = rows
        return matches


class Journal:
    def __init__(self, store, existing, command, recipe):
        self.store = store
        self.existing = existing
        self.worker = digest([command, recipe])

    def restore(self, job):
        if self.existing is MISSING:
            return 0
        s = self.existing
        fields = {"schema", "job", "worker", "input", "step", "generation", "phase", "state", "result"}
        if (not isinstance(s, dict) or set(s) != fields or s["schema"] != STATE_SCHEMA
                or s["job"] != job.key or s["worker"] != self.worker or line(s["input"]) != line(job.work)
                or type(s["step"]) is not int or not 0 <= s["step"] <= 100000
                or type(s["generation"]) is not int or not 1 <= s["generation"] < 2147483647
                or s["phase"] not in ("ready", "effect", "done")
                or (s["phase"] != "done" and s["result"] is not None)):
            raise ValueError("stored job does not match this service or its input")
        job.step, job.checkpoint = s["step"], s["state"]
        job.finished, job.effect_open = s["phase"] == "done", s["phase"] == "effect"
        job.result = s["result"]
        return s["generation"]

    def save(self, job, generation):
        if generation >= 2147483647:
            raise StoreError("generation limit")
        phase = "done" if job.finished else "effect" if job.effect_open else "ready"
        self.store.write("J", dict(schema=STATE_SCHEMA, job=job.key, worker=self.worker,
                                   input=job.work, step=job.step, generation=generation,
                                   phase=phase, state=job.checkpoint, result=job.result))


# Each accepted phrase has a complete, side-effect-free meaning. No shell evaluates it.
OPERATIONS = {
    "length": ("count bytes", "byte length", "バイト数を数える", "バイト数を数えて", "バイト数"),
    "crc32": ("crc32", "compute crc32", "crc32を計算", "crc32を計算して", "crc32を計算する"),
    "adler32": ("adler32", "compute adler32", "adler32を計算", "adler32を計算して", "adler32を計算する"),
}
REDUCTIONS = {"each", "sum", "max"}


def make_tool(instruction):
    text = " ".join(instruction.strip().lower().rstrip("。.!").split())
    reduction = "each"
    for suffix, mode in ((" and sum", "sum"), ("して合計", "sum"), ("を合計", "sum"),
                         (" and take the maximum", "max"), ("の最大値", "max")):
        if text.endswith(suffix):
            text = text[:-len(suffix)]
            reduction = mode
            break
    text = re.sub(r"^(?:各(?:テキスト|文字列)の|各行の|各文字列について)", "", text)
    text = re.sub(r" (?:of|for|in) each (?:text|string|line)$", "", text)
    op = next((key for key, names in OPERATIONS.items() if text in names), None)
    if op is None:
        raise ValueError("unknown instruction; try 'count bytes in each line and sum' or '各行のCRC32を計算'")
    return {"schema": TOOL_SCHEMA, "operation": op, "reduce": reduction}


def validate_recipe(plan):
    if (not isinstance(plan, dict) or set(plan) != {"schema", "operation", "reduce"}
            or plan["schema"] != TOOL_SCHEMA or plan["operation"] not in OPERATIONS
            or plan["reduce"] not in REDUCTIONS):
        raise ValueError("unknown stored tool")
    return plan


def baseline(op):
    return {"length": len, "crc32": zlib.crc32, "adler32": zlib.adler32}[op]


def native_crc():
    # Only the fixed, image-supplied ELF and the documented CRC32 ABI are callable.
    path = "/lib/aarch64-linux-gnu/liblzma.so.5"
    if os.uname().machine not in ("aarch64", "arm64") or not os.path.isfile(path):
        return None
    with open(path, "rb") as source:
        header = source.read(20)
        if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\xb7\x00":
            return None
        sha = hashlib.sha256(header)
        while block := source.read(65536):
            sha.update(block)
    try:
        lib = ctypes.CDLL(path)
        func = lib.lzma_crc32
    except (AttributeError, OSError):
        return None
    func.argtypes = (ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32)
    func.restype = ctypes.c_uint32
    return sha.hexdigest(), lambda data: func(data, len(data), 0)


def tune_crc(sample, candidate):
    reference = zlib.crc32
    result = {"backend": "zlib", "sample_bytes": len(sample)}
    if candidate is None:
        return result, reference
    elf, native = candidate
    corpus = [b"", b"\x00\xff", bytes(range(256)), sample]
    if any(native(data) != reference(data) for data in corpus):
        return result, reference
    times = [[], []]
    calls = min(128, max(4, 32768 // max(1, len(sample))))
    for trial in range(7):
        for index in ((0, 1) if trial % 2 == 0 else (1, 0)):
            fn = (reference, native)[index]
            begin = time.perf_counter_ns()
            for _ in range(calls):
                fn(sample)
            times[index].append(time.perf_counter_ns() - begin)
    medians = [int(statistics.median(t)) // calls for t in times]
    result.update(zlib_ns=medians[0], liblzma_ns=medians[1], elf_sha256=elf)
    if medians[1] * 100 < medians[0] * 95 and sum(b < a for a, b in zip(*times)) >= 5:
        result["backend"] = "liblzma"
        return result, native
    return result, reference


def tool_worker(source, sink):
    request = json.loads(source.readline(16384))
    if request.get("protocol") != "kagiroi.service.v1" or request.get("op") != "resume":
        raise ValueError("expected a service job")
    payload = request["input"]
    recipe, inputs = validate_recipe(payload["recipe"]), payload["items"]
    if not isinstance(inputs, list) or not all(isinstance(s, str) for s in inputs):
        raise ValueError("tool input must be a JSON list of text")
    identity = {k:request[k] for k in ("protocol", "job", "generation", "step")}
    step = identity["step"]
    state = request["checkpoint"] if step else {"values": [], "engine": None}
    values = state["values"]
    if not 0 <= step <= len(inputs) or not isinstance(values, list) or len(values) != step:
        raise ValueError("tool checkpoint mismatch")
    op = recipe["operation"]
    engine, fn = state["engine"], baseline(op)
    if op == "crc32" and step < len(inputs):
        candidate = native_crc()
        if engine is None or (engine.get("backend") == "liblzma"
                and (candidate is None or candidate[0] != engine.get("elf_sha256"))):
            engine, fn = tune_crc(inputs[step].encode("utf-8"), candidate)
        elif engine.get("backend") == "liblzma":
            fn = candidate[1]
    for text in inputs[step:]:
        values.append(fn(text.encode("utf-8")))
        print(line(dict(identity, op="checkpoint", state={"values": values, "engine": engine})), file=sink, flush=True)
        identity["step"] += 1
        if json.loads(source.readline(16384)) != dict(identity, op="ack"):
            raise ValueError("checkpoint unconfirmed")
    result = {"each": lambda: values, "sum": lambda: sum(values),
              "max": lambda: max(values, default=None)}[recipe["reduce"]]()
    print(line(dict(identity, op="finish", value=result)), file=sink, flush=True)


def run_session(args, api, store):
    kind, action = args[:2]
    if kind not in ("service", "tool"):
        raise ValueError("unknown job type")
    spec = None
    if kind == "tool":
        check_name(args[2])
        spec = store.read("T")
        if action == "make":
            recipe = make_tool(" ".join(args[3:]))
            if spec is MISSING:
                store.write("T", recipe)
            elif spec != recipe:
                raise ValueError("tool name already has a different definition")
            return recipe
        if spec is MISSING:
            raise ValueError("tool not found")
        validate_recipe(spec)
        key, rest = check_name(args[3]), args[4:]
        command = ["/usr/bin/python3.11", "-I", "-S", "-B", TOOL, "worker"]
    else:
        key = check_name(args[2])
        sep = args.index("--", 3)
        rest, command = args[3:sep], args[sep + 1:]
        if not command or not os.path.isabs(command[0]):
            raise ValueError("name the service's absolute executable after --")
    if action not in ("run", "step", "resume"):
        raise ValueError("choose run, step or resume")
    saved = store.read("J")
    if action == "resume":
        if rest or saved is MISSING or not isinstance(saved, dict) or "input" not in saved:
            raise ValueError("resume requires an existing job and no new input")
        work = saved["input"]
    else:
        if len(rest) != 1:
            raise ValueError("supply one quoted JSON input")
        work = api.decode(rest[0])
        if spec is not None:
            if not isinstance(work, list) or not all(isinstance(x, str) for x in work):
                raise ValueError("tool input must be a JSON list of text")
            work = {"recipe": spec, "items": work}
    if spec is not None and (not isinstance(work, dict) or work.get("recipe") != spec):
        raise ValueError("stored job belongs to a different tool")
    journal = Journal(store, saved, command, spec)
    first = 0 if saved is MISSING else saved["step"]
    return api.supervise(command, key, work, 5, journal=journal,
                         stop_after=first + 1 if action == "step" else None)


def storage_session(args, api):
    try:
        result = run_session(args, api, Storage())
        print("#" + line(result), flush=True)
        return 0 if result.get("status") in (None, "done", "paused") else 1
    except (ValueError, KeyError, TypeError, IndexError, OSError, StoreError, RecursionError) as error:
        print("#Error: " + str(error).replace("\n", " "), flush=True)
        return 1


if __name__ == "__main__":
    if sys.argv[1:] != ["worker"]:
        sys.exit("use tool make, tool run or tool resume in Dawn")
    tool_worker(sys.stdin, sys.stdout)
