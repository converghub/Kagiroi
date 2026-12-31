"""Read a single shared observation through the local, read-only stdio server."""

import json
import os
from pathlib import Path
import re
import select
import subprocess
import time

import guest_mcp as mcp
import owner
from probe import digest, encode
from sampling import number, require
from scope import DIAGNOSTIC, SCHEMA


def query(args):
    params = {}
    for name, key in (("section", "section"), ("list", "path"), ("search", "query"), ("read_file", "path")):
        value = getattr(args, name)
        if value is not None:
            params[key] = value
            break
    else:
        name = "screen" if args.screen else "overview"
    for name_in, key in (("sequence", "expected_sequence"), ("offset", "offset"), ("limit", "limit")):
        if (value := getattr(args, name_in)) is not None:
            params[key] = value
    tool = "kagiroi_" + name
    if not mcp.valid_arguments(tool, params):
        return None
    return {"name": tool, "arguments": params}


def _plan(work, args):
    """Use the settings as evidence only. Never execute JSON-supplied commands."""
    entry = Path(__file__).with_name("guest_view.py")
    require(entry == entry.resolve(strict=True))
    with owner.open_dir(work) as fd:
        directory = os.fstat(fd)
        raw, file_info = owner.read_file(fd, "follow.json" if args.follow else "client.json", 16384)
        export, _ = owner.read_file(fd, "export.json", 2048)
        session = json.loads(export)["session"]
        require(args.session is None or session == args.session)
        policy, stamp = owner.authority(fd, session)
        require(encode(policy) == export and (not args.follow or policy["follow"]))
        require(0 <= time.time_ns() - policy["issued_unix_ns"] < policy["ttl_seconds"] * owner.NS)
        pin = None
        if not args.follow:
            pin = json.loads(raw)["mcpServers"]["kagiroi"]["args"][-1]
            require(type(pin) is str and re.fullmatch("[0-9a-f]{64}", pin))
        expected = owner.client(work, session, digest(export), pin)
        require(raw == encode(expected))
        server = expected["mcpServers"]["kagiroi"]
        require(server["args"][3] == str(entry))
        return ([server["command"], *server["args"]], policy, stamp, owner.stamp(file_info),
                directory.st_dev, directory.st_ino)


def _result(line, expected, maximum):
    require(len(line) <= maximum and line.endswith(b"\n") and line.count(b"\n") == 1)
    reply = json.loads(line)
    require(type(reply) is dict and reply.keys() == {"id", "jsonrpc", "result"}
            and reply["jsonrpc"] == "2.0" and number(reply["id"], expected, expected))
    # The bundled endpoint emits exactly one canonical UTF-8 JSON value per line.
    require(json.dumps(reply, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                       allow_nan=False).encode() + b"\n" == line)
    return reply["result"]


def _exchange(argv, request):
    """Complete initialization before sending the one requested tool call."""
    version = "2025-11-25"
    hello = {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": version, "capabilities": {},
                        "clientInfo": {"name": "kagiroi-inspect", "version": "1"}}}
    ready = {"jsonrpc": "2.0", "method": "notifications/initialized"}
    call = {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": request}
    deadline = time.monotonic() + 10
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env={"LC_ALL": "C", "PATH": "/usr/bin:/bin"}, close_fds=True) as process:
        try:
            process.stdin.write(encode(hello) + b"\n")
            process.stdin.flush()
            line = bytearray()
            while not line.endswith(b"\n"):
                require(select.select([process.stdout], [], [], max(0, deadline - time.monotonic()))[0])
                part = os.read(process.stdout.fileno(), 4096)
                require(part and len(line) + len(part) <= mcp.MAX_LINE)
                line.extend(part)
            init = _result(line, 1, mcp.MAX_LINE)
            require(init["protocolVersion"] == version and init["serverInfo"]["name"] == "kagiroi-guest-view"
                    and "tools" in init["capabilities"])
            data, error = process.communicate(encode(ready) + b"\n" + encode(call) + b"\n",
                                              timeout=deadline - time.monotonic())
            require(process.returncode == 0 and not error)
            return _result(data, 2, mcp.MAX_VIEW)
        finally:
            if process.poll() is None:
                process.kill()


def _observation(result, policy, args):
    value = result["structuredContent"]
    parts = result["content"]
    require(type(value) is dict and result["isError"] is ("error" in value)
            and number(value["elapsed_ms"]))
    require(parts[0]["type"] == "text" and encode(json.loads(parts[0]["text"])) == encode(value))
    require(value["session"] == policy["session"] and value["schema"] == SCHEMA
            and value["mode"] == ("sampling" if args.follow else "saved")
            and all(type(value[k]) is type(v) and value[k] == v for k, v in DIAGNOSTIC.items()))
    sequence, count = value["sequence"], policy["samples"]
    require(number(sequence, 1, count) if args.follow else number(sequence, count + 1, count + 1))
    mismatch = args.sequence is not None and sequence != args.sequence
    require(mismatch == (value.get("error") == "sequence_changed"))
    if "error" in value:
        require(value.keys() == {*mcp.LABELS, "error"} and value["error"] in
                ("sequence_changed", "section_unavailable", "offset_out_of_range",
                 "text_unavailable", "directory_unavailable", "screen_unavailable"))
    elif args.section is not None:
        require(value["section"] == args.section and args.section in ("overview", *policy["share"]))
    elif args.read_file is not None:
        require(value["path"] == args.read_file and "text" in policy["share"])
    elif args.list is not None:
        require(value["path"] == args.list)
    if args.screen and "error" not in value:
        require(policy["screen"] and len(parts) == 2 and parts[1]["type"] == "image"
                and parts[1]["mimeType"] == "image/png")
        value["screen"]["data"] = parts[1]["data"]
        require(mcp.screen_available(value["screen"], appliance=True))
    else:
        require(len(parts) == 1)
    return value


def inspect(root, args):
    try:
        request = query(args)
        if request is None:
            print(encode({"error": "invalid_query", **DIAGNOSTIC}).decode("ascii"))
            return 1
        work = owner.check_dir(root, args.work)
        plan = _plan(work, args)
        value = _observation(_exchange(plan[0], request), plan[1], args)
        require(_plan(work, args) == plan)
    except (OSError, ValueError, KeyError, IndexError, TypeError, RecursionError, subprocess.SubprocessError):
        value = {"error": "view_unavailable", **DIAGNOSTIC}
    print(encode(value).decode("ascii"))
    return int("error" in value)
