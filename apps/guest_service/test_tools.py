"""Run with python3 -I -S -B apps/guest_service/test_tools.py."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent


def module(name):
    spec = importlib.util.spec_from_file_location(name, HERE / (name + ".py"))
    obj = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(obj)
    return obj


tools, supervisor = module("tools"), module("supervisor")
live = module("live")


class LiveTools(unittest.TestCase):
    def setUp(self):
        self.session = live.Session(vars(tools))
        self.command = self.session.command
        self.command("make a count bytes in each line and sum")
        self.command("make b crc32")

    def complete(self):
        reports = []
        for _ in range(live.PairedTrial.PAIRS + live.PairedTrial.WARMUP):
            self.session.advance(reports.append)
        return reports

    def test_live_operations_keep_independent_generations_and_release_inputs(self):
        self.command("watch a")
        self.assertEqual(self.command('run a ["雪","雪","x"]')["value"], 7)
        self.assertEqual(self.command("status a")["pending"], "measuring")
        with self.assertRaises(ValueError):
            self.command("apply a 1")
        self.assertEqual(self.command('run b ["abc"]')["value"], [tools.zlib.crc32(b"abc")])
        self.assertEqual(self.command('run a ["a"]')["value"], 1)
        reports = self.complete()
        self.assertEqual(len(reports), 1)
        self.assertEqual(reports[0]["pairs"], 40)
        self.assertNotIn("雪", repr(reports))
        self.assertIsNone(self.session.operations["a"].items)
        with self.assertRaises(ValueError):
            self.command("apply b 1")
        with self.assertRaises(ValueError):
            self.command("apply a 2")
        self.assertEqual(self.command("apply a 1")["active"], "unique")
        self.assertEqual(self.command('run a ["雪","雪","x"]')["value"], 7)
        self.assertEqual(self.command("status b")["active"], "direct")
        self.assertEqual(self.command("undo a")["active"], "direct")
        self.assertEqual(self.command("status a")["requests"], 3)
        self.command("watch a")
        self.command('run a ["next"]')
        self.complete()
        with self.assertRaises(ValueError):
            self.command("apply a 1")
        self.assertEqual(self.command("discard a")["pending"], None)

    def test_different_answer_or_timeout_releases_candidate_and_preserves_active(self):
        op = self.session.operations["a"]
        op.engines["unique"] = lambda items: 99
        for failure in ("answer", "timeout", "discard"):
            self.command("watch a")
            self.assertEqual(self.command('run a ["x"]')["value"], 1)
            if failure == "timeout":
                op.trial.deadline = 0
            if failure == "discard":
                self.command("discard a")
                self.assertEqual(self.complete(), [])
            else:
                self.assertEqual(self.complete(), [dict(tool="a", rejected=True, active="direct")])
            self.assertIsNone(op.items)
            self.assertIsNone(op.trial)
            with self.assertRaises(ValueError):
                self.command("apply a " + str(op.generation))
            self.assertEqual(self.command('run a ["x","y"]')["value"], 2)

    def test_watch_cannot_select_paths_or_invoke_effectful_services(self):
        for command in ("make ../x crc32", "make x sh /tmp/worker", "make a crc32",
                        "watch a --command", "run a [1]", "apply a None",
                        "run a " + json.dumps(["a"] * 257)):
            with self.assertRaises(ValueError):
                self.command(command)
        self.assertEqual(self.command("status a")["requests"], 0)

    def test_a_rule_is_bounded_arithmetic_and_never_anything_else(self):
        for bad in ("", 1, None, "R+1", "RA++", "A1", "0", "1", "R0/", "R2-", "R B /",
                    "A" * 16, "R11111111++++++++", "a", "Ｒ", "R\n", "R;echo", "R/"):
            with self.assertRaises(ValueError, msg=repr(bad)):
                live.KeepRule(bad)
        for bad in ("-", "0", "65537", "000001", "2.0", "７", "1 2"):
            with self.assertRaises(ValueError):
                self.command(f"make book bounded drawing index {bad} R")
        with self.assertRaises(ValueError):
            self.command("make book bounded drawing index 1024 RB/")
        self.assertNotIn("book", self.session.operations)

    def book(self):
        index = tools.SheetIndex()
        base = index.parse([["A", "cat"], ["B", "dog"]])
        whole, _ = index.build(base)
        budget = index.size(whole[:1])
        self.assertEqual(budget, index.size(whole[1:]))
        self.command(f"make book bounded drawing index {budget} RA*B/")
        return self.session.operations["book"]

    def test_builtin_redraw_is_opt_in_and_starts_on_the_original_rule(self):
        with patch.object(live, "REVIEWED_REDRAW", None), self.assertRaises(ValueError):
            self.command("make book bounded drawing index 8192 @redraw")
        with patch.object(live, "REVIEWED_REDRAW", "A"):
            result = self.command("make book bounded drawing index 8192 @redraw")
            self.assertEqual((result["active"], result["candidate"]), ("RB/", "A"))
            self.assertEqual(self.command("status book")["rule"], "RB/")
        with patch.object(live, "REVIEWED_REDRAW", "eval()"), self.assertRaises(ValueError):
            self.command("make bad bounded drawing index 8192 @redraw")

    def test_limited_postings_are_searchable_across_switch_and_restore(self):
        op = self.book()
        with self.assertRaises(ValueError):
            self.command("watch book")
        op.run([["B", "dog"], ["A", "cat"]])
        self.assertEqual(op.run([["A", "rat"], ["B", "dog"]])["retained"], ["A"])
        self.command("watch book")
        active = self.command('run book [["A","bat"],["B","dog"]]')
        self.assertEqual((active["active"], active["reused"]), ("density", []))
        self.assertEqual(self.command('find book "dog"')["matches"], {"B": [1]})
        self.assertEqual(self.complete()[0]["generation"], 1)
        before = self.command("status book")
        with patch.object(op.index, "build", side_effect=ValueError("simulate error")):
            with self.assertRaises(ValueError):
                self.command("apply book 1")
        self.assertEqual(self.command("status book"), before)
        self.assertEqual(self.command("apply book 1")["rule"], "RA*B/")
        self.assertEqual([p.name for p in op.pages], ["B"])
        self.assertEqual(self.command('find book "bat"')["matches"], {"A": [1]})
        next_edit = op.run([["A", "pat"], ["B", "dog"]])
        self.assertEqual(next_edit["reused"], ["B"])
        self.assertEqual(next_edit["retained_bytes"], op.budget)
        self.assertEqual(self.command("undo book")["rule"], "RB/")
        self.assertEqual([p.name for p in op.pages], ["A"])
        self.assertEqual(self.command('find book "pat"')["matches"], {"A": [1]})
        self.assertEqual(self.command('find book "dog"')["matches"], {"B": [1]})

    def test_ages_expire_and_an_old_comparison_cannot_change_new_pages(self):
        op = self.book()
        sheets = [["A", "cat"], ["B", "dog"]]
        for _ in range(11):
            op.run(sheets)
        self.assertEqual(op.ages, {"A": 8, "B": 8})
        for finished in (False, True):
            op.control("watch", "")
            op.run(sheets)
            if finished:
                self.complete()
            op.run([["B", "dog"], ["C", "鹿"]])
            self.assertEqual(op.ages, {"B": 8, "C": 1})
            self.assertEqual((op.items, op.pending, op.trial), (None, None, None))
            with self.assertRaises(ValueError):
                op.control("apply", str(op.generation))
            self.assertEqual(self.command('find book "cat"')["matches"], {})
        op.control("watch", "")
        op.run(sheets)
        op.control("forget", "")
        self.assertEqual(self.complete(), [])
        self.assertEqual((op.sheets, op.pages, op.ages, op.items), ((), (), {}, None))
        self.assertEqual(self.command('find book "dog"')["matches"], {})
        self.assertEqual(op.run(sheets)["reused"], [])

    def test_partial_pages_cannot_supply_bad_results_or_exceed_the_limit(self):
        op = self.book()
        items = [["A", "cat"], ["B", "dog"]]
        op.run(items)
        op.pages = (op.pages[0]._replace(postings=b"{}"),)
        self.assertEqual(op.control("find", '"cat"')["matches"], {"A": [1]})
        self.assertEqual(op.run(items)["reused"], [])
        prior = op.sheets, op.pages, op.ages
        with self.assertRaises(ValueError):
            op.run([["illegal", *["x"] * 513]])
        self.assertEqual((op.sheets, op.pages, op.ages), prior)
        tiny = live.BudgetDrawing(op.index, 1, "A")
        for _ in range(2):
            self.assertEqual(tiny.run(items)["retained_bytes"], 0)
            self.assertEqual(tiny.control("find", '"dog"')["matches"], {"B": [1]})
        large = live.BudgetDrawing(op.index, 65536, "A")
        large.run(items)
        self.assertEqual(large.run(items)["reused"], ["A", "B"])

    def test_one_sheet_update_search_undo_and_forget(self):
        self.command("make plans drawing index")
        self.command('run plans [["B","駅前"],["A","Ａ１ A1","a1"],["C","撤去"]]')
        self.assertEqual(self.command('find plans "a1"')["matches"], {"A": [1, 2]})
        self.command("watch plans")
        self.command('run plans [["A","Ａ１ A1","a1"],["B","新駅"]]')
        op = self.session.operations["plans"]
        original = op.items
        self.assertEqual(op.engines["reuse"](original)[1], ("A",))
        self.command('run plans [["A","Ａ１ A1","a1"],["C","新駅"]]')
        self.assertIs(op.items, original)
        self.assertEqual(self.complete()[0]["generation"], 1)
        self.assertIsNone(op.items)
        self.command("apply plans 1")
        result = self.command('run plans [["A","Ａ１ A1","a1"],["B","公園"]]')
        self.assertEqual((result["rebuilt"], result["reused"], result["removed"]),
                         (["B"], ["A"], ["C"]))
        self.assertEqual(self.command('find plans "新駅"')["matches"], {})
        self.assertEqual(self.command('find plans "公園"')["matches"], {"B": [1]})
        self.assertEqual(self.command("undo plans")["active"], "full")
        self.command("watch plans")
        self.command('run plans [["A","new"]]')
        self.command("forget plans")
        self.assertEqual(self.complete(), [])
        self.assertEqual((op.items, op.trial, op.pages), (None, None, ()))
        self.assertEqual(self.command('find plans "new"')["matches"], {})
        with self.assertRaises(ValueError):
            self.command("apply plans 2")

    def test_index_recomputes_for_corruption_missing_identity_and_model_changes(self):
        index = tools.SheetIndex()
        data = index.parse([["A", "ガス ｶﾞｽ"], ["B", ""]])
        pages, _ = index.build(data)
        self.assertEqual(index.find(pages, "ガス"), {"A": [1]})
        damaged = (pages[0]._replace(postings=b"{}"), pages[1])
        self.assertEqual(index.build(data, damaged), (pages, ("B",)))
        with self.assertRaises(ValueError):
            index.find(damaged, "gas")
        for changed in ("different tokenizer", None):
            index.context = changed
            latest, hits = index.build(data, pages)
            self.assertEqual(hits, ())
            self.assertEqual(latest, index.build(data)[0])
            pages = latest
        self.assertEqual(index.build(data, pages)[1], ())

    def test_measured_cutoff_requires_explicit_switch_and_verified_pages(self):
        for bad in ("0/8", "9/8", "4/8 extra", "4/0", "01/8"):
            with self.assertRaises(ValueError):
                self.command("make atlas adaptive drawing index " + bad)
        spec = self.command("make atlas adaptive drawing index 2/8")
        self.assertEqual(spec["minimum"], "2/8")
        self.command('run atlas [["A","a"],["B","b"],["C","c"],["D","d"]]')
        self.command("watch atlas")
        one = self.command('run atlas [["A","a"],["B","1"],["C","1"],["D","1"]]')
        self.assertEqual(one["method"], "full")
        self.complete()
        self.command("apply atlas 1")
        two = self.command('run atlas [["A","a"],["B","2"],["C","2"],["D","2"]]')
        self.assertEqual(two["reused"], ["A"])
        op = self.session.operations["atlas"]
        op.pages = (op.pages[0]._replace(postings=b"{}"), *op.pages[1:])
        three = self.command('run atlas [["A","a"],["B","3"],["C","3"],["D","3"]]')
        self.assertEqual((three["method"], three["reused"]), ("full", []))
        self.assertEqual(self.command('find atlas "a"')["matches"], {"A": [1]})

    def test_invalid_drawing_or_oversized_result_does_not_replace_current_index(self):
        self.command("make plans drawing index")
        self.command('run plans [["A","old"]]')
        self.command("watch plans")
        for data in (None, [[]], [[1]], [["A", False]], [["../a"]], [["A"], ["A"]],
                     [["A"] + [""] * 513], [["B", chr(0xd800)]], [["A", "㍿" * 3000]]):
            with self.assertRaises(ValueError):
                self.command("run plans " + json.dumps(data))
        self.assertTrue(self.command("status plans")["watch"])
        self.assertEqual(self.command('find plans "old"')["matches"], {"A": [1]})


class Store:
    def __init__(self):
        self.files = {}

    def read(self, key):
        return json.loads(self.files[key]) if key in self.files else tools.MISSING

    def write(self, key, value):
        self.files[key] = tools.line(value)


class DurableTools(unittest.TestCase):
    def test_named_recipe_progress_survives_loss_of_all_process_state(self):
        saved = Store()
        run = supervisor.supervise
        def local(command, *args, **kw):
            self.assertEqual(command[-2:], [tools.TOOL, "worker"])
            return run([sys.executable, "-I", "-S", "-B", str(HERE / "tools.py"), "worker"], *args, **kw)
        def enter(words):
            return tools.run_session(["tool", *words], supervisor, saved)
        with patch.object(supervisor, "supervise", local):
            plan = enter(["make", "lengths", "count bytes in each line and sum"])
            self.assertEqual(plan, tools.make_tool("各行のバイト数を合計"))
            partial = enter(["step", "lengths", "job", '["雪","ab"]'])
            self.assertEqual((partial["status"], partial["step"]), ("paused", 1))
            saved.files = dict(saved.files)
            result = enter(["resume", "lengths", "job"])
            self.assertEqual(result["result"], 5)
            self.assertEqual(result["attempts"][0]["start_step"], 1)
            self.assertEqual(enter(["resume", "lengths", "job"])["attempts"], [])
            with self.assertRaises(ValueError):
                enter(["run", "lengths", "job", '["new input"]'])
            with self.assertRaises(ValueError):
                enter(["make", "lengths", "crc32"])

    def test_persisted_grant_denies_replay_after_owner_death(self):
        store = Store()
        job = supervisor.Job("key", 17)
        journal = tools.Journal(store, tools.MISSING, ["fixed"], None)
        job.effect_open = True
        journal.save(job, 2)
        reopened = tools.Journal(store, store.read("J"), ["fixed"], None)
        result = supervisor.supervise(["fixed"], "key", 17, 1, journal=reopened)
        self.assertEqual((result["status"], result["attempts"]), ("outcome_unknown", []))

    def test_failed_storage_grant_never_reaches_the_worker(self):
        with tempfile.TemporaryDirectory() as temp:
            effect = Path(temp) / "effect"
            code = ("import sys,json,pathlib; r=json.loads(input()); "
                    "print(json.dumps(dict({k:r[k] for k in ('protocol','job','step','generation')},op='begin_effect')),flush=True); "
                    "a=json.loads(input()); pathlib.Path(sys.argv[1]).write_text('x') if a['op']=='ack' else None")
            class Failed(Store):
                def write(self, key, state):
                    if state['phase'] == 'effect':
                        raise tools.StoreError("disk offline")
                    super().write(key, state)
            store = Failed()
            with self.assertRaises(tools.StoreError):
                supervisor.supervise([sys.executable, "-I", "-S", "-c", code, str(effect)],
                    "job", 1, 1, journal=tools.Journal(store, tools.MISSING, ["fixed"], None))
            self.assertFalse(effect.exists())

    def test_wrong_native_output_and_slower_native_code_keep_baseline(self):
        base = tools.zlib.crc32
        decision, fn = tools.tune_crc(b"abc", ("a" * 64, lambda b: base(b) ^ 1))
        self.assertEqual((decision["backend"], fn(b"abc")), ("zlib", base(b"abc")))
        # Identical timings can never replace the shipped default.
        with patch.object(tools.time, "perf_counter_ns", return_value=100):
            decision, _ = tools.tune_crc(b"abc", ("a" * 64, base))
        self.assertEqual(decision["backend"], "zlib")

    def test_unsupported_instruction_and_named_slot(self):
        for text in ("delete files and count bytes", "crc32; cat /etc/hosts", ""):
            with self.assertRaises(ValueError):
                tools.make_tool(text)
        with self.assertRaises(ValueError):
            tools.check_name("../different")


if __name__ == "__main__":
    unittest.main()
