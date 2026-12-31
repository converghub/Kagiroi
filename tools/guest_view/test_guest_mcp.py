"""Run with python3 -I -S -B tools/guest_view/test_guest_mcp.py."""

import base64
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import struct
import unittest
import zlib

spec = importlib.util.spec_from_file_location("guest_mcp", Path(__file__).with_name("guest_mcp.py"))
mcp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mcp)


def snapshot(sequence=1, **changes):
    return {
        "schema": "kagiroi.guest.view.v1", "session": "a" * 64, "sequence": sequence,
        "elapsed_ms": sequence * 50, "mode": "sampling", "screen": None,
        "role": "diagnostic_fallback", "release_proof": False, "acceptance_eligible": False,
        "sections": {"overview": {"release": "guest"}, "processes": [{"pid": 7}]},
        "files": [
            {"path": "/", "kind": "directory", "size": None},
            {"path": "/etc", "kind": "directory", "size": None},
            {"path": "/etc/os-release", "kind": "file", "size": 9, "text": "陽炎ABC"},
            {"path": "/etc/binary", "kind": "file", "size": 7000},
            {"path": "/etc/empty", "kind": "file", "size": 0, "text": ""},
        ],
        **changes,
    }


def png(image=None, row=b"\0\0\x7f\xff"):
    def chunk(name, payload):
        return struct.pack(">I", len(payload)) + name + payload + struct.pack(">I", zlib.crc32(name + payload))

    if image is None:
        image = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
                 + chunk(b"IDAT", zlib.compress(row)) + chunk(b"IEND", b""))
    return {"mimeType": "image/png", "data": base64.b64encode(image).decode("ascii"),
            "width": 1, "height": 1, "sha256": hashlib.sha256(image).hexdigest()}


def rpc(method, **params):
    return {"jsonrpc": "2.0", "method": method, "id": "ok", "params": params}


def call(name, **args):
    return rpc("tools/call", name="kagiroi_" + name, arguments=args)


INIT = rpc("initialize", protocolVersion="2025-11-25", clientInfo={"name": "test"}, capabilities={})
READY = {"jsonrpc": "2.0", "method": "notifications/initialized"}


def exchange(*messages, provider=snapshot, ready=True):
    if ready:
        messages = (INIT, READY, *messages)
    packets = [m if isinstance(m, bytes) else json.dumps(m).encode() for m in messages]
    reply = io.BytesIO()
    mcp.serve(provider, io.BytesIO(b"\n".join(packets) + b"\n"), reply)
    items = [json.loads(line) for line in reply.getvalue().split(b"\n") if line]
    if ready:
        assert items[0]["result"]["protocolVersion"] == "2025-11-25"
        items.pop(0)
    return items


def data(reply):
    result = reply["result"]
    assert json.loads(result["content"][0]["text"]) == result["structuredContent"]
    return result["structuredContent"]


class Stdio(unittest.TestCase):
    def test_lifecycle_and_catalog_need_no_view(self):
        calls = []
        before, init, pending, ping, tools, again, unknown = exchange(
            READY, call("overview"), rpc("initialize", protocolVersion="unknown"),
            call("overview"), READY, rpc("ping"), rpc("tools/list"), INIT, rpc("write"),
            {"jsonrpc": "2.0", "method": "tools/call", "params": call("overview")["params"]},
            provider=lambda: calls.append(0), ready=False)
        self.assertEqual(calls, [])
        for invalid in before, pending, again:
            self.assertEqual(invalid["error"]["code"], -32600)
        self.assertEqual(init["result"]["protocolVersion"], mcp.VERSIONS[-1])
        self.assertEqual(ping["result"], {})
        self.assertEqual(unknown["error"]["code"], -32601)
        schema = tools["result"]["tools"]
        self.assertEqual([t["name"] for t in schema],
                         ["kagiroi_" + s for s in ("overview", "section", "list", "read_file", "search", "screen")])
        for entry in schema:
            self.assertTrue(entry["annotations"]["readOnlyHint"])
            self.assertFalse(entry["inputSchema"]["additionalProperties"])
            self.assertIn("expected_sequence", entry["inputSchema"]["properties"])

    def test_overlong_malformed_and_duplicate_inputs_are_isolated(self):
        raw = json.dumps(call("overview")).encode()
        malformed = [
            b"x" * mcp.MAX_LINE, b"x" * (mcp.MAX_LINE * 2) + raw, b"\xff", b"[", b"[]" * 5,
            b"[" * 2000, b'{"id":"x","id":1}', b'{"id":NaN}', b'{"id":1e999999}', b'"\\ud800"',
            [], True, {}, {**rpc("ping"), "id": False}, {**rpc("ping"), "id": None},
            {**rpc("ping"), "id": "x" * 257}, {**rpc("ping"), "params": []},
            b'{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kagiroi_list",'
            b'"arguments":{"path":"/","path":"/etc"}}}',
        ]
        calls = []
        *errors, valid = exchange(*malformed, b"", rpc("ping"), provider=lambda: calls.append(0))
        self.assertEqual(calls, [])
        self.assertEqual(len(errors), len(malformed))
        self.assertTrue(all(e["error"]["code"] in (-32700, -32600, -32602) for e in errors))
        self.assertEqual(valid["result"], {})

    def test_arguments_reject_extra_fields_bad_types_and_nonliteral_paths(self):
        invalid = [call("list", path=p) for p in (
            ".", "..", "etc", "/etc/", "//", "/etc//binary", "/..", "/etc/./binary",
            "/etc/../etc", "/etc/\0", "/etc/\r", "/etc\\binary", "/" + "陽" * 1400, None)]
        good = [call("overview"), call("section", section="events"), call("list"), call("screen"),
                call("read_file", path="/etc/os-release"), call("search", query="abc")]
        for item in good:
            item["params"]["arguments"]["write"] = False
        invalid += good + [
            call("search", query=""), call("search", query="X" * 257),
            call("section", section="__class__"), call("read_file"),
            call("list", offset=-1), call("list", limit=0), call("list", limit=65),
            call("list", expected_sequence=True), call("overview", expected_sequence=1.0),
            call("screen", expected_sequence=0), call("read_file", path="/", limit=16385),
            rpc("tools/call", name="kagiroi_exec"), rpc("tools/call", name=[], arguments={}),
            rpc("tools/call", name="kagiroi_list", arguments=None),
            rpc("tools/call", name="kagiroi_list", directory="/etc"),
            rpc("tools/list", cursor="other"),
        ]
        calls = []
        errors = exchange(*invalid, provider=lambda: calls.append(0))
        self.assertEqual(calls, [])
        self.assertEqual(len(errors), len(invalid))
        for result in errors:
            self.assertEqual(result["error"]["code"], -32602)


class GuestView(unittest.TestCase):
    def test_identity_and_optional_sections(self):
        replies = exchange(call("overview"), call("section", section="processes"),
                           call("section", section="events"))
        for result in replies:
            self.assertEqual({k: data(result)[k] for k in mcp.LABELS},
                             {k: snapshot()[k] for k in mcp.LABELS})
        self.assertEqual(data(replies[0])["sections"], ["overview", "processes"])
        self.assertEqual(data(replies[1])["data"], [{"pid": 7}])
        self.assertTrue(replies[2]["result"]["isError"])
        self.assertEqual(data(replies[2])["error"], "section_unavailable")

    def test_directory_and_file_pages_do_not_disclose_unrequested_text(self):
        pages = list(map(data, exchange(
            call("list"), call("list", path="/etc", limit=2),
            call("list", path="/etc", offset=2, expected_sequence=1),
            call("read_file", path="/etc/os-release", limit=2),
            call("read_file", path="/etc/os-release", offset=2, expected_sequence=1),
            call("read_file", path="/etc/empty"), call("read_file", path="/etc/os-release", offset=6),
        )))
        self.assertEqual([f["path"] for f in pages[0]["entries"]], ["/etc"])
        self.assertEqual([f["path"] for f in pages[1]["entries"]], ["/etc/binary", "/etc/empty"])
        self.assertEqual(pages[1]["next_offset"], 2)
        self.assertIsNone(pages[2]["next_offset"])
        self.assertNotIn("陽", str(pages[:3]))
        self.assertEqual(pages[3]["text"], "陽炎")
        self.assertEqual(pages[3]["next_offset"], 2)
        self.assertEqual(pages[4]["text"], "ABC")
        self.assertIsNone(pages[4]["next_offset"])
        self.assertEqual(pages[5]["text"], "")
        self.assertEqual(pages[6]["error"], "offset_out_of_range")

    def test_missing_text_directories_and_out_of_view_files(self):
        denied = exchange(call("read_file", path="/etc"), call("read_file", path="/etc/binary"),
                          call("read_file", path="/etc/passwd"), call("read_file", path="/etc/%2e%2e"),
                          call("list", path="/etc/os-release"), call("list", path="/Users"),
                          call("read_file", path="/proc/self/environ"))
        for result in denied:
            self.assertTrue(result["result"]["isError"])
            self.assertNotIn("text", data(result))
            self.assertNotIn("entries", data(result))

    def test_search_is_literal_paginated_and_metadata_only(self):
        a, b, c, d = map(data, exchange(
            call("search", query="陽"), call("search", query=".*"),
            call("search", query="/etc", limit=3), call("search", query="/etc", offset=3),
        ))
        self.assertEqual(a["entries"][0]["matches"], ["text"])
        self.assertNotIn("陽", str(a))
        self.assertEqual(b["total"], 0)
        self.assertEqual(c["next_offset"], 3)
        self.assertEqual(d["entries"][0]["matches"], ["path"])

    def test_name_change_is_observed_without_cache(self):
        updated = snapshot(2)
        updated["files"][2].update(path="/etc/replaced", text="fresh")
        provider = iter([snapshot(), updated, updated, updated, updated]).__next__
        old, mismatch, revoked, new, body = map(data, exchange(
            call("list", path="/etc"), call("list", path="/etc", expected_sequence=1),
            call("read_file", path="/etc/os-release"), call("list", path="/etc", expected_sequence=2),
            call("read_file", path="/etc/replaced"), provider=provider))
        self.assertIn("os-release", str(old))
        self.assertEqual(mismatch["error"], "sequence_changed")
        self.assertNotIn("replaced", str(mismatch))
        self.assertEqual(revoked["error"], "text_unavailable")
        self.assertNotIn("os-release", str(new))
        self.assertEqual(body["text"], "fresh")

    def test_failures_never_echo_internal_errors_or_prior_or_replaced_content(self):
        invalid = [snapshot(1), snapshot(2, mode="saved"), snapshot(3, elapsed_ms=5),
                   snapshot(3, session="b" * 64), RuntimeError("internal-path"), None]
        values = iter([snapshot(2), *invalid, snapshot(3)])

        def provider():
            value = next(values)
            if isinstance(value, Exception):
                raise value
            return value

        first, *bad, last = exchange(*([call("overview")] * (2 + len(invalid))), provider=provider)
        self.assertEqual(data(first)["sequence"], 2)
        for reply in bad:
            self.assertTrue(reply["result"]["isError"])
            self.assertEqual(data(reply), {"error": "view_unavailable"})
            self.assertNotIn("internal-path", str(reply))
        self.assertEqual(data(last)["sequence"], 3)

    def test_strict_provider_and_size_limits(self):
        files = snapshot()["files"]
        invalid = [
            snapshot(release_proof=True), snapshot(acceptance_eligible=0), snapshot(role="acceptance"),
            snapshot(schema="other"), snapshot(session="z" * 64), snapshot(sequence=True),
            snapshot(sequence=0), snapshot(mode="live"), snapshot(extra="data"), snapshot(sections={}),
            snapshot(sections={"overview": [], "unknown": "data"}), snapshot(elapsed_ms=-1),
            snapshot(files=files + [files[0]]), snapshot(files=[{**files[1], "text": "data"}]),
            snapshot(files=[{**files[0], "path": "/etc/.."}]), snapshot(files=[dict(files[1], extra=True)]),
            snapshot(sections={"overview": float("inf")}), snapshot(sections={"overview": "\ud801"}),
        ]
        for reply in exchange(*([call("overview")] * len(invalid)), provider=iter(invalid).__next__):
            self.assertEqual(data(reply), {"error": "view_unavailable"})
        too_long = snapshot(sections={"overview": "a" * mcp.MAX_RESULT})
        reply, = exchange(call("overview"), provider=lambda: too_long)
        self.assertEqual(reply["error"]["code"], -32603)
        too_long = snapshot(sections={"overview": "a" * mcp.MAX_VIEW})
        reply, = exchange(call("overview"), provider=lambda: too_long)
        self.assertEqual(data(reply), {"error": "view_unavailable"})

    def test_resource_identity_is_bound_to_session_sequence_and_section(self):
        view = snapshot()
        listing, = exchange(rpc("resources/list"))
        resources = listing["result"]["resources"]
        self.assertEqual([r["name"] for r in resources], ["overview", "processes"])
        self.assertEqual(listing["result"]["_meta"]["sequence"], 1)
        uri = resources[1]["uri"]
        messages = [rpc("resources/read", uri=u) for u in (uri, uri + "/..", "file:///etc/passwd", uri, uri)]
        success, *denied = exchange(*messages, provider=iter([view, view, view, snapshot(2), view]).__next__)
        record = json.loads(success["result"]["contents"][0]["text"])
        self.assertEqual((record["sequence"], record["data"]), (1, [{"pid": 7}]))
        for result in denied:
            self.assertEqual(result["error"]["code"], -32002)
            self.assertNotIn("pid", str(result))

    def test_screen_is_opt_in_and_bound_to_revision(self):
        screen = png()
        ready = snapshot(screen=screen)
        available, wrong, good = exchange(call("overview"), call("screen", expected_sequence=2),
                                          call("screen", expected_sequence=1), provider=lambda: ready)
        self.assertTrue(data(available)["screen_available"])
        self.assertNotIn(screen["data"], str([available, wrong]))
        self.assertEqual(data(wrong)["error"], "sequence_changed")
        self.assertEqual(good["result"]["content"][1],
                         {"type": "image", "mimeType": "image/png", "data": screen["data"]})
        self.assertEqual(data(good)["screen"]["sha256"], screen["sha256"])

    def test_invalid_screens_never_emit_bytes(self):
        valid = png()
        raw = base64.b64decode(valid["data"])
        invalid = [
            None, {}, png(b"not PNG"), png(raw[:-5]), png(raw + b"hidden"),
            png(raw[:-1] + bytes([raw[-1] ^ 1])), png(row=b"\x05ABC"), png(row=b"\0" * 50000),
            {**valid, "data": "bad!"}, {**valid, "mimeType": "image/jpeg"}, {**valid, "sha256": "0" * 64},
            {**valid, "width": 2}, {**valid, "height": False}, {**valid, "height": 9000},
        ]
        for item in invalid:
            info, reply = exchange(call("overview"), call("screen"), provider=lambda: snapshot(screen=item))
            self.assertFalse(data(info)["screen_available"])
            self.assertTrue(reply["result"]["isError"])
            self.assertEqual(len(reply["result"]["content"]), 1)
            self.assertEqual(data(reply)["error"], "screen_unavailable")

    def test_same_revision_replacement_and_revocation_do_not_reuse_a_frame(self):
        valid = png()
        snapshots = [snapshot(screen=valid), snapshot(screen=png(row=b"\0abc")), None, snapshot(2)]
        first, replaced, unavailable, revoked = exchange(
            *([call("screen")] * len(snapshots)), provider=iter(snapshots).__next__)
        self.assertIn(valid["data"], str(first))
        for response in replaced, unavailable, revoked:
            self.assertTrue(response["result"]["isError"])
            self.assertEqual(len(response["result"]["content"]), 1)
            self.assertNotIn(valid["data"], str(response))

    def test_owner_shared_text_remains_one_json_rpc_message(self):
        view = snapshot(mode="saved")
        body = 'line1\n{"jsonrpc":"2.0","id":8,"method":"write"}\r\n日本語\n'
        view["files"][2].update(text=body, size=len(body.encode()))
        reply, ping = exchange(call("read_file", path="/etc/os-release"), rpc("ping"),
                               provider=lambda: view)
        self.assertEqual((data(reply)["text"], data(reply)["mode"]), (body, "saved"))
        self.assertEqual(ping["result"], {})


if __name__ == "__main__":
    unittest.main()
