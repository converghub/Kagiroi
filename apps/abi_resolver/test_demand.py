"""Application-independent discovery. Actual ARM64 execution is tested separately."""
from copy import deepcopy
from io import BytesIO
from pathlib import Path
import itertools
import struct
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import evolve
from evolution import adapt, demand, demand_proof, single, wire
from probe import ROOT, digest, encode


def record(nr=0, typ=0, name=b""):
    return struct.pack("<4sHBB256s", b"KDM\x01", nr, typ, len(name), name)


START = record()
COMMAND = record(79, 2, b"vector")
DATA = record(56, 1, b"maps/index.xml")
ELF = {"package": "3"*64, "sha256": "4"*64}
ASSET = {"package": "7"*64, "sha256": "1"*64, "bytes": 14}
EMPTY = {"tools": {}, "data": {}}
TOOLS = {"tools": {"vector": ELF}, "data": {}}
BOTH = {"tools": {"vector": ELF}, "data": {"maps/index.xml": ASSET}}
OFFER = {"tools": {"vector": ELF, "other": ELF},
         "data": {"maps/index.xml": ASSET, "maps/extra.xml": ASSET}}


def hints(offer=OFFER, active=EMPTY):
    return {"round": 0, "parent": "a"*64, "available": offer, "active": active}


class Capture:
    def __init__(self, events=None):
        self.events = events
        self.rows = []

    def take(self):
        return next(self.events)

    def expect(self, event):
        if self.events is None:
            self.rows.extend(wire.packets(event))
        elif encode(self.take()) != encode(event):
            raise ValueError("choice differs")


def outcome(value=b"result", code=0, err=b""):
    def channel(s):
        return {"length": len(s), "sha256": digest(s), "truncated": False}
    return {"exit": code, "stdout": channel(value), "stderr": channel(err)}


class Selection(unittest.TestCase):
    def test_recursive_choices_expose_only_requested_and_currently_permitted_slots(self):
        first = demand.choose(TOOLS, EMPTY, START + DATA + COMMAND + COMMAND)
        self.assertEqual(first["selected"], TOOLS)
        self.assertEqual(first["unavailable"], [["data", "maps/index.xml"]])
        self.assertEqual(demand.choose(OFFER, TOOLS, START)["selected"], TOOLS)
        second = demand.choose(OFFER, TOOLS, START + DATA)
        self.assertEqual(second["selected"], BOTH)
        self.assertEqual(second["add"], {"tools": {}, "data": BOTH["data"]})
        last = demand.choose(OFFER, BOTH, START + DATA + COMMAND)
        self.assertEqual(last["add"], EMPTY)
        self.assertEqual(last["selected"], BOTH)

    def test_subset_exhaustion_and_unknown_requests_match_exact_lean_inputs(self):
        slots = [("tools", "vector", COMMAND), ("tools", "other", record(221, 2, b"other")),
                 ("data", "maps/index.xml", DATA)]
        def subset(i):
            return {k: {n: OFFER[k][n] for j, (kind, n, _) in enumerate(slots)
                        if k == kind and i & (1 << j)} for k in EMPTY}
        total = 0
        for a, b, c in itertools.product(range(8), repeat=3):
            if b & ~a:
                continue
            raw = START + b"".join(r for i, (_, _, r) in enumerate(slots) if c & (1 << i))
            active, offered = subset(b), subset(a)
            decision = demand.choose(offered, active, raw)
            self.assertEqual(decision["selected"], subset(b | (a & c)))
            old, allowed, requested, new, delta = demand_proof.masks(hints(offered, active), decision)
            self.assertEqual((old | (requested & allowed), new & ~old, new & allowed), (new, delta, new))
            total += 1
        self.assertEqual(total, 216)

    def test_names_cannot_change_or_transfer_authorization(self):
        changed = deepcopy(TOOLS)
        changed["tools"]["vector"]["package"] = "e"*64
        for bad in (changed, EMPTY, {"tools": {"Vector": ELF, "vector": ELF}, "data": {}}):
            with self.assertRaises(ValueError):
                demand.choose(bad, TOOLS, START)
        with self.assertRaises(ValueError):
            demand.choose(TOOLS, EMPTY, START + record(221, 2, b"../vector"))
        renamed = {"data": {}, "tools": {"tile": ELF}}
        self.assertEqual(demand.choose(renamed, EMPTY, START + COMMAND)["selected"], EMPTY)
        self.assertEqual(demand.choose(renamed, EMPTY, START + record(79,2,b"tile"))["selected"], renamed)

    def test_search_does_not_establish_execution_and_lost_data_cannot_close_the_chain(self):
        search = demand.choose(OFFER, EMPTY, START + COMMAND)
        attempted = demand.choose(OFFER, EMPTY, START + record(221, 2, b"vector"))
        self.assertEqual(search["selected"], attempted["selected"])
        self.assertEqual(search["failed_exec"], [])
        self.assertEqual(attempted["failed_exec"], ["vector"])
        with self.assertRaisesRegex(ValueError, "capacity"):
            demand.choose(OFFER, EMPTY, START + COMMAND + record(0, 5))

    def test_missing_operations_reported_separately_never_enable_helpers(self):
        answer = demand.choose(OFFER, EMPTY, START + record(421, 3)*2 + record(101, 4))
        self.assertEqual(answer["operations"], {"enosys": [421], "unsupported": [101]})
        self.assertEqual(answer["selected"], EMPTY)

    def test_malformed_truncated_and_unrelated_records_have_no_partial_selection(self):
        for bad in [b"", COMMAND, START + b"x", START*257, START+record(1,0),
                    START + record(35,1,b"maps/index.xml"), START + record(221,1,b"maps/index.xml"),
                    START + record(56,2,b"vector"), START + record(101,4,b"x"),
                    START + COMMAND[:-1] + b"\x01", START + record(79,2,b"\xff"), START + record(1,5),
                    START + record(56,1,b"x/../y"), START + record(79,2,b"/absolute")]:
            with self.assertRaises(ValueError):
                demand.choose(OFFER, EMPTY, bad)

    def test_lossless_and_bound_multiframe_replay(self):
        cfg = {"role": "execute", "discovery": hints(), "fallback": True}
        raw = START + (COMMAND + DATA)*127 + START
        io = Capture()
        demand.send(io, cfg, BytesIO(raw))
        self.assertEqual(demand.receive(Capture(wire.recover(io.rows)), cfg)["selected"], BOTH)
        altered = deepcopy(io.rows)
        altered[-1]["answer"] = "c"*64
        with self.assertRaises(ValueError):
            demand.receive(Capture(wire.recover(altered)), cfg)
        with self.assertRaises(ValueError):
            demand.receive(Capture(wire.recover(io.rows)), dict(cfg, tools={"vector": ELF["sha256"]}))
        with self.assertRaises(ValueError):
            demand.receive(Capture(wire.recover(io.rows)), dict(cfg, discovery=dict(hints(), parent="b"*64)))

    def test_lean_uses_indices_only_and_is_sensitive_to_every_input(self):
        answer = demand.choose(OFFER, EMPTY, START + DATA + COMMAND)
        text = demand_proof.statement(hints(), answer)
        self.assertNotIn(b"maps/index.xml", text)
        self.assertNotIn(b"vector", text)
        self.assertNotEqual(text, demand_proof.statement(hints(), dict(answer, selected=TOOLS)))
        self.assertNotEqual(text, demand_proof.statement(dict(hints(), round=1), answer))

    def test_large_certificate_covers_last_missing_request_without_a_deeper_lean_limit(self):
        offered = {"tools": {f"tool{i:04d}": ELF for i in range(2048)},
                   "data": {f"supply/item{i:04d}.xml": ASSET for i in range(1024)}}
        raw = START + b"".join(record(79, 2, f"unknown{i}".encode()) for i in range(255))
        response = demand.choose(offered, EMPTY, raw)
        state = hints(offered, EMPTY)
        words = demand_proof.masks(state, response)
        self.assertEqual(words, (0, (1 << 3072) - 1, ((1 << 255) - 1) << 3072, 0, 0))
        statement = demand_proof.statement(state, response).decode()
        rendered = statement.split("def entries :", 1)[1].split("theorem observed", 1)[0]
        self.assertEqual(rendered.count("⟨"), 104)
        self.assertEqual(rendered.count("[") - 1, 13)
        self.assertIn("⟨0, 0, 2147483647, 0, 0⟩", rendered)
        self.assertNotIn("set_option maxRecDepth", statement)

    def test_clock_alignment_reports_actual_start_even_when_scheduled_late(self):
        for phase, expected in ((1, None), (49_999_999, None), (50_000_000, 0.955),
                                (878_156_750, 0.12684325)):
            late = 12_995_000_000
            with patch.object(single.time, "time_ns", side_effect=[10**10+phase, late]), \
                    patch.object(single.time, "sleep") as pause:
                self.assertEqual(single.start_window(), late)
                if expected is None:
                    pause.assert_not_called()
                else:
                    pause.assert_called_once_with(expected)

    def test_only_explicit_adaptation_appends_the_private_lookup_directory(self):
        env = single.environment({"tools": {"vector": ELF}}, [], None)
        self.assertEqual(env["PATH"], ROOT + "/tools:/usr/bin:/bin")
        for cfg in [{"fallback": True}, {"fallback": True, "tools": {"vector": ELF}}]:
            env = single.environment(cfg, [], None)
            self.assertEqual(env["PATH"], "/usr/bin:/bin:" + ROOT + "/tools")
            self.assertNotIn("KAGIROI_ABI_DEMAND", env)
        with self.assertRaises(ValueError):
            demand.begin({"role": "execute", "discovery": hints(), "fallback": True}, {})

    def test_confirmation_requires_stable_unobserved_passes_and_both_prior_failures(self):
        good, wrong = outcome(), outcome(b"wrong")
        pairs = {"matched": True, "strict": True, "pairs": [{"kagiroi": {"result": good}}]}
        result = adapt.verdict(pairs, [], [wrong, wrong], digest(b"result"), good)
        self.assertTrue(result["confirmed"] and result["recovered"])
        for controls in ([], [wrong], [wrong, outcome(b"error", 1)], [good, good],
                         [{"error": "TimeoutExpired"}]*2):
            self.assertFalse(adapt.verdict(pairs, [], controls, None, good)["recovered"])
        for function, extended, expected, last in [
                (pairs, [{"matched": False, "same_second": True}], None, good),
                (pairs, [], digest(b"different"), good), (pairs, [], None, wrong),
                (dict(pairs, matched=False), [], None, good)]:
            result = adapt.verdict(function, extended, [wrong, wrong], expected, last)
            self.assertFalse(result["confirmed"] or result["recovered"])
        for obj in [outcome(b""), outcome(err=b"warning"), outcome(code=1)]:
            bad = dict(pairs, pairs=[{"kagiroi": {"result": obj}}])
            self.assertFalse(adapt.verdict(bad, [], [], None, obj)["confirmed"])

    def test_an_optional_tool_can_change_normal_output_without_recovery(self):
        good, other = outcome(), outcome(b"optional")
        pairs = {"matched": True, "strict": True, "pairs": [{"kagiroi": {"result": good}}]}
        decision = adapt.verdict(pairs, [], [other, other], None, good)
        self.assertTrue(decision["changed"] and decision["confirmed"])
        self.assertFalse(decision["prior_failed"] or decision["recovered"])
        before = outcome(b"", 127)
        self.assertTrue(adapt.verdict(pairs, [], [before, before], None, good)["recovered"])
        other = outcome(err=b"optional")
        self.assertFalse(adapt.verdict(pairs, [], [other, other], digest(b"result"), good)["recovered"])

    def test_an_added_helper_may_not_replace_a_previous_system_binding(self):
        entry = {"sha256": digest(b"a"), "location": "rootfs", "path": "/lib/x.so", "needed": []}
        first = {"x.so": entry}
        providers = {"x.so": entry, "other.so": {"sha256": digest(b"x"), "location": "pool"}}
        self.assertEqual(adapt.extend_dependencies(first, {"dependencies": providers}), providers)
        for changed in (None, dict(entry, location="pool"), dict(entry, sha256=digest(b"b")),
                        dict(entry, needed=["other.so"])):
            with self.assertRaises(ValueError):
                adapt.extend_dependencies(first, {"dependencies": {"x.so": changed}})

    def test_automatic_choices_do_not_use_manual_overrides(self):
        parser = evolve.parser()
        args = parser.parse_args(["adapt","area","--program","main","--learned","learned",
                                  "--supply-dir","tools","--arg=-q"])
        self.assertEqual(args.supply_dir, [Path("tools")])
        self.assertEqual(args.arg, ["-q"])
        first = adapt.arguments(args, EMPTY, {}, "execute")
        self.assertEqual((first.tool_package, first.data_path), ([], []))
        binding = (Path("supplied.deb"), "usr/bin/vector")
        nxt = adapt.arguments(args, BOTH, {"vector": binding}, "execute")
        self.assertEqual((nxt.tool_package, nxt.data_path), ([binding], ["maps/index.xml"]))
        self.assertIsNone(nxt.discovery)
        self.assertEqual(first.tool_package, [])


if __name__ == "__main__":
    unittest.main()
