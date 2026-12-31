"""Run from the repository with python3 -I -S -B apps/abi_resolver/test_resolver.py."""

import io
import itertools
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from bundle import corpus, public_cases
from elf import dynamic, soname
from guest import launch, train
from journal import BLOCK, Journal, recover
from probe import digest, fingerprint, valid_expectation
from resolve import Depot, MODES, choose, missing


class ResolverTests(unittest.TestCase):
    def test_all_three_node_graphs_against_relation_powers(self):
        names = ("a", "b", "c")
        edges = tuple(itertools.product(names, repeat=2))
        depot = Depot("", {n: digest(n.encode()) for n in names})
        for mask in range(1 << len(edges)):
            adj = {n: {b for i, (a, b) in enumerate(edges)
                       if a == n and mask & (1 << i)} for n in names}
            depot.imports = adj.__getitem__
            for bits in range(8):
                roots = {n for i, n in enumerate(names) if bits & (1 << i)}
                one = set().union(*(adj[n] for n in roots))
                two = set().union(*(adj[n] for n in one))
                inputs = list(roots) + ["external", "external"]
                self.assertEqual(set(depot.plan(inputs, "closure")), roots | one | two)
                self.assertEqual(set(depot.plan(inputs, "direct")), roots)
                self.assertEqual(depot.plan(inputs, "system"), ())

    def test_selection_preserves_individual_passes(self):
        sets = [{x for x in range(3) if mask & (1 << x)} for mask in range(8)]
        for scores in itertools.product(sets, repeat=len(MODES)):
            values = dict(zip(MODES, scores))
            for mask in range(4):
                observed = {m for i, m in enumerate(MODES[1:]) if mask & (1 << i)}
                mode = choose(observed, values)
                if mode != "system":
                    self.assertIn(mode, observed)
                    self.assertGreater(values[mode], values["system"])
        self.assertEqual(choose({"direct"}, dict(system={0}, direct={1, 2})), "system")

    def test_depot_refuses_substitution_or_mixed_directories(self):
        with tempfile.TemporaryDirectory() as temp:
            sha = digest(b"a")
            path = Path(temp) / sha
            path.mkdir()
            (path / "lib.so").write_bytes(b"b")
            depot = Depot(temp, {"lib.so": sha})
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                depot.plan(["lib.so"], "direct")
            (path / "sidecar").touch()
            with self.assertRaisesRegex(ValueError, "sidecar"):
                depot.plan(["lib.so"], "direct")
            with self.assertRaises(ValueError):
                Depot(temp, {"lib.so": sha, "x": sha})

    def test_rejects_unsafe_names_and_malformed_binaries(self):
        for name in ("", "..", "/lib/foo.so", "a:b", "../etc", "a\n", "$ORIGIN", "x" * 256):
            with self.assertRaises(ValueError):
                soname(name)
        for raw in (b"", b"\x7fELF" + bytes(60), b"\x7fELF\x02\x01\x01" + bytes(64)):
            with self.assertRaises(ValueError):
                dynamic(raw)

    def test_an_error_is_never_a_valid_expectation(self):
        self.assertFalse(valid_expectation({}))
        self.assertFalse(valid_expectation(fingerprint({"error": "TimeoutExpired"})))
        good = {"exit": 0, "length": 1, "stdout": digest(b"x"), "stderr": digest(b"")}
        self.assertTrue(valid_expectation(good))
        for change in (dict(exit=False), dict(length=0), dict(stderr=""), dict(exit=1)):
            self.assertFalse(valid_expectation(dict(good, **change)))

    def test_trials_are_disjoint_and_do_not_distribute_holdout_answers(self):
        data = corpus()
        for row in public_cases(data, "holdout"):
            self.assertEqual(set(row), {"command", "args", "stdin", "sha256"})
        self.assertTrue(all("expected" in row for row in public_cases(data, "learn")))

    def test_missing_module_requires_specific_loader_diagnostic(self):
        result = {"exit": 127, "diagnostic": "bin: error while loading shared libraries: "
                  "libnew.so.7: cannot open shared object file: No such file or directory\n"}
        self.assertEqual(missing(result), "libnew.so.7")
        self.assertIsNone(missing(dict(result, exit=0)))
        self.assertIsNone(missing(dict(result, diagnostic="no such file")))

    def test_journal_binds_trial_order_integrity_and_completeness(self):
        out = io.BytesIO()
        nonce = digest(b"trial")
        writer = Journal(out, nonce)
        writer.add({"test": 1})
        writer.add({"test": 2})
        writer.close()
        data = out.getvalue()
        self.assertEqual(recover(data[BLOCK:] + data[:BLOCK], nonce), [{"test": 1}, {"test": 2}])
        for damaged in (data[:BLOCK], data[BLOCK:], data + data[:BLOCK],
                        data.replace(b'"test":2', b'"test":4'), data[:-1]):
            with self.assertRaises(ValueError):
                recover(damaged, nonce)
        with self.assertRaises(ValueError):
            recover(data, digest(b"other"))

    def test_observed_loader_failure_must_explain_the_gain(self):
        name = "libdemo.so.1"
        depot = Depot("/store", {name: digest(b"provider")})
        depot.imports = lambda _: ()
        observed = {"exit": 127, "length": 0, "stdout": digest(b""), "stderr": digest(b"err"),
                    "diagnostic": "app: error while loading shared libraries: "
                    "libdemo.so.1: cannot open shared object file: No such file or directory\n"}
        expected = {"exit": 0, "length": 1, "stdout": digest(b"x"), "stderr": digest(b"")}
        for key in ("first", "renamed"):
            cases = [dict(command=key, expected=expected)]
            for problem, decision in ((observed, "direct"), (dict(observed, exit=2), "system")):
                log = Journal(io.BytesIO(), digest(b"trial"))
                with patch("guest.measure", return_value=expected) as probe:
                    mode, _ = train(cases, {key: [name]}, depot, {key: ((), problem)}, log)
                self.assertEqual(mode, decision)
                probe.assert_called_once_with(cases[0], depot.paths([name]))

    def test_external_launch_executes_once_without_corpus_or_retries(self):
        depot = Depot("store", {})
        policy = dict(schema=1, mode="closure", cpu_hint=False)
        with patch("guest.read", return_value=b"data"), \
                patch("guest.dynamic", return_value=(None, ("libc.so.6",))), \
                patch("guest.os.execve", side_effect=OSError) as execute:
            with self.assertRaises(OSError):
                launch("/home/new", ["/home/new", "arg"], policy, depot)
        execute.assert_called_once()
        self.assertEqual(execute.call_args.args[:2], ("/home/new", ["/home/new", "arg"]))
        self.assertNotIn("LD_LIBRARY_PATH", execute.call_args.args[2])


if __name__ == "__main__":
    unittest.main()
