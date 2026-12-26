"""One greeting edit in a disposable Dawn workspace, over local MCP stdio."""
import hashlib
import json
import os
import re
import stat
import sys

WORK = "/workspace/kagiroi"
SEED = "/opt/kagiroi/s2a-source"
SOURCE = "apps/hello_world/src/main.rs"
BASE = "Hello from Kagiroi User Space!"
LITERAL = ('const GREETING: &[u8] = b"' + BASE + '\\n";').encode()
MESSAGE = re.compile(r"[A-Za-z][A-Za-z0-9 ,.!?-]{0,63}")
MAX_SOURCE = 64 * 1024
MAX_FRAME = 16 * 1024
MODERN = "2026-07-28"
PROTOCOL_KEY = "io.modelcontextprotocol/protocolVersion"
INFO = {"name": "kagiroi-hello", "version": "1"}
TOOL = {
    "name": "set_greeting",
    "description": "Replace only the original hello_world greeting in the Kagiroi guest once. "
                   "Supply a different short ASCII greeting. No build or shell command is run.",
    "inputSchema": {
        "type": "object", "additionalProperties": False, "required": ["greeting"],
        "properties": {"greeting": {"type": "string", "maxLength": 64,
                                     "pattern": "^" + MESSAGE.pattern + "$"}},
    },
    "annotations": {"readOnlyHint": False, "destructiveHint": True,
                    "idempotentHint": False, "openWorldHint": False},
}


def directory(root):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY
    fd = os.open("/", flags)
    try:
        for name in (root + "/" + SOURCE).split("/")[1:-1]:
            child = os.open(name, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise


def read_regular(parent, name):
    fd = os.open(name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=parent)
    with os.fdopen(fd, "rb") as stream:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or not 0 < st.st_size <= MAX_SOURCE:
            raise ValueError("not a regular source")
        data = stream.read(st.st_size + 1)
        if len(data) != st.st_size:
            raise ValueError("source changed")
        return data, (st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns)


def edit(greeting):
    if not isinstance(greeting, str) or not MESSAGE.fullmatch(greeting) or greeting == BASE:
        raise ValueError("invalid greeting")
    seed = directory(SEED)
    try:
        original, _ = read_regular(seed, "main.rs")
    finally:
        os.close(seed)
    if original.count(LITERAL) != 1 or original.count(BASE.encode()) != 1:
        raise ValueError("unexpected seed")
    candidate = original.replace(BASE.encode(), greeting.encode(), 1)
    parent = directory(WORK)
    pending = ".kagiroi-hello.pending"
    created = None
    try:
        before = read_regular(parent, "main.rs")
        if before[0] != original:
            raise ValueError("not the original")
        # Serialize this editor's writers. Never remove another writer's file.
        fd = os.open(pending, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                     0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as out:
            st = os.fstat(fd)
            created = (st.st_dev, st.st_ino)
            out.write(candidate)
        saved, identity = read_regular(parent, pending)
        if saved != candidate or identity[:2] != created or read_regular(parent, "main.rs") != before:
            raise ValueError("conflicting edit")
        os.rename(pending, "main.rs", src_dir_fd=parent, dst_dir_fd=parent)
        created = None
        if read_regular(parent, "main.rs")[0] != candidate:
            raise ValueError("could not verify the result")
    finally:
        try:
            if created is not None:
                st = os.stat(pending, dir_fd=parent, follow_symlinks=False)
                if (st.st_dev, st.st_ino) == created:
                    os.unlink(pending, dir_fd=parent)
        finally:
            os.close(parent)
    return {"path": SOURCE, "greeting": greeting, "original_sha256": hashlib.sha256(original).hexdigest(),
            "candidate_sha256": hashlib.sha256(candidate).hexdigest()}


def unique(pairs):
    data = dict(pairs)
    if len(data) != len(pairs):
        raise ValueError("duplicate property")
    return data


def response(rid, value=None, error=None):
    result = {"jsonrpc": "2.0", "id": rid}
    if error is not None:
        result["error"] = {"code": error, "message": "Unsupported or invalid request"}
    else:
        result["result"] = value
    return result


class Session:
    def __init__(self):
        self.phase = "new"
        self.modern = False

    def complete(self, rid, **result):
        if self.modern:
            result["resultType"] = "complete"
        return response(rid, result)

    def handle(self, request):
        if not isinstance(request, dict) or request.get("jsonrpc") != "2.0":
            return response(None, error=-32600)
        method = request.get("method")
        params = request.get("params", {})
        if "id" not in request:
            if method == "notifications/initialized" and self.phase == "starting":
                self.phase = "ready"
            return None
        rid = request["id"]
        if type(rid) not in (int, str) or not isinstance(method, str) or not isinstance(params, dict):
            return response(None, error=-32600)
        if method == "ping":
            return self.complete(rid)
        if method == "server/discover" and self.phase == "new":
            meta = params.get("_meta")
            if not isinstance(meta, dict) or meta.get(PROTOCOL_KEY) != MODERN:
                return response(rid, error=-32602)
            # Discovery replaces the initialize exchange in the new protocol.
            self.modern = True
            self.phase = "ready"
            return self.complete(rid, supportedVersions=[MODERN], capabilities={"tools": {}},
                                 _meta={"io.modelcontextprotocol/serverInfo": INFO},
                                 ttlMs=0, cacheScope="private")
        if method == "initialize" and self.phase == "new":
            versions = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
            protocol = params.get("protocolVersion")
            self.phase = "starting"
            return response(rid, {"protocolVersion": protocol if protocol in versions else versions[0],
                                  "capabilities": {"tools": {}},
                                  "serverInfo": INFO})
        if self.phase not in ("ready", "spent"):
            return response(rid, error=-32600)
        if method == "tools/list":
            return self.complete(rid, tools=[TOOL])
        if method != "tools/call":
            return response(rid, error=-32601)
        args = params.get("arguments")
        if (params.get("name") != TOOL["name"] or not isinstance(args, dict)
                or set(args) != {"greeting"} or set(params) - {"name", "arguments", "_meta"}):
            return response(rid, error=-32602)
        if self.phase == "spent":
            return response(rid, error=-32600)
        # A lost reply must not cause a second write, even if the caller retries.
        self.phase = "spent"
        try:
            receipt = edit(args["greeting"])
            text, failed = json.dumps(receipt), False
        except OSError as exc:
            text, failed = "Edit not confirmed. Guest errno %s. Check the source before retrying." % exc.errno, True
        except ValueError:
            text, failed = "Edit not confirmed. Check the greeting and the original source.", True
        return self.complete(rid, isError=failed, content=[{"type": "text", "text": text}])


def serve(source, output):
    session = Session()
    while line := source.readline(MAX_FRAME + 1):
        if len(line) > MAX_FRAME or not line.endswith(b"\n"):
            return 1
        try:
            reply = session.handle(json.loads(line.decode("utf-8"), object_pairs_hook=unique))
        except (ValueError, RecursionError):
            reply = response(None, error=-32700)
        if reply is not None:
            output.write(json.dumps(reply, separators=(",", ":")).encode() + b"\n")
            output.flush()
    return 0


if __name__ == "__main__":
    sys.exit(serve(sys.stdin.buffer, sys.stdout.buffer))
