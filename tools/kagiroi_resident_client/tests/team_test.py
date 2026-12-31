"""Local pair: protocol, ownership and candidate identity without an external model."""
import io
import json
from pathlib import Path
import sys
import time
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import team

TASK = "task-" + "a" * 64
BASE = "e" * 40
URL = "http://127.0.0.1:9999"
DATA = dict(schema="kagiroi.resident.team.v1", task=TASK, commit=BASE,
            invites=[["first", "A"], ["second", "B"]])
OP = "rop-" + "a" * 64


def pair():
    return team.Team(*(team.Resident(role, URL, "target", DATA, time.monotonic() + 60)
                       for role in ("writer", "reader")))


class Contract(unittest.TestCase):
    def test_codes_are_separate_and_only_two(self):
        for bad in [dict(task=BASE), dict(commit=TASK), dict(invites=[["same", "a"], ["same", "b"]]),
                    dict(invites=[["one", "two"]]), dict(url="https://example.invalid")]:
            with self.subTest(bad=bad), self.assertRaises(team.Stop):
                team.handoff(io.StringIO(json.dumps({**DATA, **bad})))
        self.assertEqual(team.handoff(io.StringIO(json.dumps(DATA))), DATA)
        a, b = pair().members
        self.assertIsNot(a.state, b.state)
        for op in ("write", "validate", "execute", "handoff", "approve"):
            with self.assertRaisesRegex(team.Stop, "operation_not_allowed"):
                b.op(op, {})

    def test_generation_margin_is_not_spent_on_proposals(self):
        r = pair().writer
        g = dict(remaining_ms=team.MIN_MS, requests_remaining=team.MIN_REQUESTS)
        entrance = dict(schema="kagiroi.resident.entrance.v1", generation=g, target_nonce="target",
                        runtime_id="rt", installation_id="id")
        with mock.patch.object(team.client, "describe", return_value=(200, entrance)):
            r.identify()
            for k in g:
                g[k] -= 1
                with self.assertRaisesRegex(team.Stop, "generation_lifetime_insufficient"):
                    r.identify()
                r.identify(leaving=True)
                g[k] += 1
            entrance["runtime_id"] = "other"
            with self.assertRaisesRegex(team.Stop, "entrance_changed"):
                r.identify()

    def test_literal_edits_are_simultaneous_not_commands(self):
        edits = [dict(before="b", after="c"), dict(before="a", after="b")]
        msg = dict(comment="あ　い", edits=edits)
        self.assertEqual(team.parse_answer(json.dumps(msg), "write", "ab"), ("あ　い", "bc"))
        for invalid in [dict(path="other"), dict(edits=[]), dict(comment="ok\nok"),
                        dict(edits=[dict(before="ab", after="")]), dict(edits=edits * 2),
                        dict(edits=[dict(before="missing", after="z")]),
                        dict(edits=[dict(before="a", after="\x00")])]:
            with self.subTest(change=invalid), self.assertRaises(team.Stop):
                team.parse_answer(json.dumps({**msg, **invalid}), "write", "ab")

    def test_no_ambiguous_decision_or_extra_action(self):
        for value in ['{"decision":"revise","decision":"approve","comment":"ok"}',
                      '{"decision":"approve","comment":"ok","shell":"bad"}',
                      '{"decision":"approve","comment":"\\u202e"}']:
            with self.assertRaises(team.Stop):
                team.parse_answer(value, "review", "source")

    def test_candidate_read_is_complete_and_bound(self):
        r = pair().reader
        row = dict(workspace="candidate", workspace_revision=2, source="candidate",
                   path="lib.rs", encoding="utf8", truncated=False, offset=0,
                   base_commit=BASE, content="試", returned_bytes=3, total_bytes=3)
        with mock.patch.object(r, "op", return_value=row) as op:
            self.assertEqual(r.read("lib.rs", 2, "candidate"), "試")
            for bad in [dict(base_commit="other"), dict(truncated=True), dict(workspace_revision=1),
                        dict(source="base"), dict(path="other"), dict(returned_bytes=2)]:
                op.return_value = {**row, **bad}
                with self.assertRaisesRegex(team.Stop, "source_mismatch"):
                    r.read("lib.rs", 2, "candidate")

    def test_only_bound_failed_test_names_reach_the_models(self):
        reader = pair().reader
        gate = dict(gate_id="cargo-test-123456abcdef", reason="CHILD_PROCESS_EXIT_FAILED",
                    failed_tests=["mod::case"])
        public = dict(schema="kagiroi.task.cycle_failure.v1", role="diagnostic_fallback",
                      target_reason=None, acceptance_eligible=False, release_proof=False,
                      failed_gates=[gate])
        def fetch(report, valid=True):
            data = json.dumps(report)
            ref = dict(name="receipt-cycle-failure.json", bytes=len(data),
                       sha256=team.digest(data) if valid else "0" * 64)
            with mock.patch.object(reader, "op", return_value=dict(
                    workspace="artifact", artifact=ref, workspace_revision=2,
                    base_commit=BASE, encoding="utf8", truncated=False, offset=0,
                    returned_bytes=len(data), total_bytes=len(data), content=data)):
                return reader.failed_tests(2, ref)
        self.assertEqual(fetch(public), ["mod::case"])
        with self.assertRaisesRegex(team.Stop, "wrong_failure_report"):
            fetch(public, False)
        for bad in [dict(acceptance_eligible=True), dict(target_reason="BOOT_TIMEOUT"),
                    dict(failed_gates=[]), dict(failed_gates=[dict(gate, failed_tests=[])]),
                    dict(failed_gates=[dict(gate, reason="DEADLINE_EXCEEDED")]),
                    dict(failed_gates=[dict(gate, failed_tests=["/private/file"])])]:
            with self.subTest(bad=bad), self.assertRaisesRegex(team.Stop, "not_test_failure"):
                fetch(dict(public, **bad))

    def test_succeeded_leave_can_be_a_noop_if_the_grant_changed_first(self):
        r = pair().reader
        r.subject, r.grant = "q", 2
        entry = dict(operation="leave", operation_id=OP, request_id="pair-id", subject_id="q",
                     state="succeeded", result=dict(kind="left", grant_epoch=3))
        reply = dict(schema="kagiroi.resident.response.v1", status="completed",
                     operation_id=OP, request_id="pair-id", task_id=TASK, error=None,
                     result=dict(operation=entry))
        with mock.patch.object(team.client, "command_op", return_value=(200, reply)), \
                mock.patch.object(team.secrets, "token_hex", return_value="id"), \
                mock.patch.object(team, "event") as log:
            for effect, reclaim in [("none", "done"), ("committed", "pending"), ("committed", "failed")]:
                entry.update(effect=effect, reclaim=reclaim)
                with self.assertRaisesRegex(team.Stop, "operation_unconfirmed"):
                    r.op("leave", {})
            log.assert_not_called()
            entry.update(effect="committed", reclaim="done")
            self.assertEqual(r.op("leave", {})["kind"], "left")
            entry.update(operation="validate", effect="none", result=dict(kind="validated"))
            w = pair().writer
            w.subject, w.pen, w.grant = "q", 1, 2
            self.assertEqual(w.op("validate", {}, 1)["kind"], "validated")

    def test_poll_is_not_a_second_submission(self):
        r = pair().writer
        r.subject, r.pen, r.grant = "m", 3, 4
        def receipt(state, **values):
            op = dict(subject_id="m", request_id="pair-id", operation_id=OP, operation="write",
                      result={"kind": "saved"}, state=state, effect="committed", reclaim="done")
            op.update(values)
            answer = dict(schema="kagiroi.resident.response.v1", request_id="pair-id",
                          operation_id=OP, task_id=TASK, error=None, result={"operation": op},
                          poll_after_ms=2000, status="accepted" if state == "started" else "completed")
            return (200 if state != "started" else 202), answer
        with mock.patch.object(team.client, "command_op", return_value=receipt("started")) as post, \
                mock.patch.object(team.client, "command_observe", return_value=receipt("succeeded")) as get, \
                mock.patch.object(team, "pause") as wait, mock.patch.object(team, "event"), \
                mock.patch.object(team.secrets, "token_hex", return_value="id"):
            self.assertEqual(r.op("write", {}, 1)["kind"], "saved")
            self.assertEqual(post.call_count, 1)
            wait.assert_called_once_with(r.deadline, 2000)
            args = post.call_args[0][0]
            self.assertEqual((args.writer_epoch, args.grant_epoch, args.expected_revision), (3, 4, 1))
            get.return_value[1]["result"]["operation"]["subject_id"] = "reader"
            with self.assertRaisesRegex(team.Stop, "wrong_receipt"):
                r.op("write", {}, 1)


class Cooperation(unittest.TestCase):
    def setUp(self):
        self.p = p = pair()
        self.log = mock.patch.object(team, "event").start()
        self.addCleanup(mock.patch.stopall)
        p.path, p.base, p.intent = "lib.rs", "base", "goal"
        self.history = []
        self.source, self.rev = "base", 0
        self.status, self.open, self.epoch = "awaiting_input", 0, 2
        self.verdict = {"passed": True, "outcome": "completed"}
        self.fixed = []
        for r in p.members:
            r.subject, r.grant, r.pen = r.model, 2, 1
            r.identify = mock.Mock()
            r.describe = lambda: dict(state="ready", grant_epoch=self.epoch, writer="muse",
                                      writer_epoch=1, workspace_revision=self.rev, intent="goal",
                                      path_scope=[p.path], external_status=self.status)
            r.op = lambda *args, actor=r: self.operation(actor, *args)
        self.rows = [dict(comment="edge"), dict(comment="first", edits=[dict(before="base", after="v1")]),
                     dict(comment="missing test", decision="revise"),
                     dict(comment="test", edits=[dict(before="v1", after="v2")]),
                     dict(comment="good", decision="approve")]
        self.infer = mock.patch.object(team.team_model, "infer", side_effect=self.reply).start()

    def reply(self, model, question, **unused):
        return dict(content=json.dumps(self.rows.pop(0)), model=model, request_id="id", usage={})

    def operation(self, actor, op, body, rev=None):
        if op == "observe":
            for f in self.fixed:
                f["current"] = f["workspace_revision"] == self.rev
            return dict(state="ready", external=dict(
                grant_epoch=self.epoch, writer="muse", writer_epoch=1, status=self.status,
                workspace_revision=self.rev, operations={"open": self.open}, expired=False,
                residents=[dict(subject_id=m.model, state="active") for m in self.p.members],
                blocked_by_unknown=[], handoff=None, fixed=self.fixed,
                current_verification=(dict(fix_id=self.fixed[-1]["fix_id"],
                                           verification=self.fixed[-1]["verification"])
                                      if self.fixed and self.fixed[-1]["current"] else None)))
        self.history.append((actor.model, op, self.rev))
        if op == "read":
            return dict(workspace="candidate", workspace_revision=self.rev, source="candidate",
                        path=self.p.path, encoding="utf8", truncated=False, offset=0,
                        base_commit=BASE, content=self.source, returned_bytes=2, total_bytes=2)
        if op == "interact":
            return dict(kind="message_posted", panel="progress")
        if op == "leave":
            self.assertEqual(actor.grant, self.epoch)
            self.epoch += 1
            return dict(kind="left", grant_epoch=self.epoch)
        self.assertEqual((actor.model, rev), ("muse", self.rev))
        if op == "write":
            self.rev += 1
            self.source = body["content_utf8"]
            return dict(kind="saved", revision=self.rev)
        self.assertEqual(op, "validate")
        current = self.verdict
        if getattr(self, "fail_first", False) and not self.fixed:
            current = {"passed": False, "outcome": "failed"}
        key = str(self.rev)
        self.fixed.append(dict(current=True, workspace_revision=self.rev, fix_id="fix"+key,
                               verification_id="check"+key, verification=current, diff_sha256="d"))
        return dict(kind="validated", workspace_revision=self.rev, fix_id="fix"+key,
                    verification_id="check"+key, **current)

    def test_plan_correction_and_only_the_reviewed_revision(self):
        self.p.work()
        calls = [c.args for c in self.infer.call_args_list]
        self.assertEqual([m for m, _ in calls], ["qwen", "muse", "qwen", "muse", "qwen"])
        self.assertIn("edge", calls[1][1])
        self.assertIn("missing test", calls[3][1])
        self.assertEqual([(m, o, r) for m, o, r in self.history if o != "interact"],
                         [("muse", "write", 0), ("qwen", "read", 1),
                          ("muse", "write", 1), ("qwen", "read", 2),
                          ("muse", "read", 2), ("muse", "validate", 2)])

    def test_change_during_inference_prevents_effects(self):
        def move(*a, **kw):
            self.epoch += 1
            return self.reply(*a, **kw)
        self.infer.side_effect = move
        with self.assertRaisesRegex(team.Stop, "task_changed"):
            self.p.work()
        self.assertFalse(self.history)

    def test_reader_must_see_what_the_writer_saved(self):
        self.p.reader.read = lambda *args: "different"
        with self.assertRaisesRegex(team.Stop, "different_candidate"):
            self.p.work()
        self.assertFalse(any(o == "validate" for _, o, _ in self.history))

    def test_unresolved_review_never_validates(self):
        self.rows[-1] = dict(comment="more", decision="revise")
        self.rows.extend([dict(comment="v3", edits=[dict(before="v2", after="v3")]),
                          dict(comment="still", decision="revise")])
        with self.assertRaisesRegex(team.Stop, "review_limit"):
            self.p.work()
        self.assertEqual(self.rev, 3)
        self.assertFalse(self.fixed)

    def test_one_repair_preserves_the_failed_result_and_requires_new_review(self):
        self.fail_first = True
        self.p.limit = 2
        self.p.reader.failed_tests = mock.Mock(return_value=["utf8::case"])
        self.rows.extend([dict(comment="bad length"), dict(comment="fixed", edits=[
            dict(before="v2", after="v3")]), dict(comment="looks good", decision="approve")])
        self.p.work()
        self.assertEqual([i["current"] for i in self.fixed], [False, True])
        self.assertEqual([i["verification"]["passed"] for i in self.fixed], [False, True])
        self.assertEqual([r for _, op, r in self.history if op == "validate"], [2, 3])
        self.assertIn("utf8::case", self.infer.call_args_list[-3].args[1])
        self.assertIn("bad length", self.infer.call_args_list[-2].args[1])
        self.assertEqual(self.infer.call_args_list[-1].args[0], "qwen")

    def test_single_candidate_budget_does_not_retry(self):
        self.fail_first = True
        with self.assertRaisesRegex(team.Stop, "verification_not_passed"):
            self.p.work()
        self.assertEqual(len(self.fixed), 1)

    def test_remaining_boot_check_is_not_a_pass(self):
        self.verdict = dict(passed=False, outcome="boot_check_remaining")
        with self.assertRaisesRegex(team.Stop, "verification_not_passed"):
            self.p.work()

    def test_pass_cannot_be_borrowed(self):
        real = self.p.snapshot
        def switched():
            x = real()
            if self.fixed:
                x["current_verification"]["fix_id"] = "other"
            return x
        self.p.snapshot = switched
        with self.assertRaisesRegex(team.Stop, "unconfirmed_verdict"):
            self.p.work()

    def test_release_refreshes_grant_and_skips_open_work(self):
        self.open = 1
        self.assertFalse(self.p.close())
        self.assertFalse(self.history)
        self.open = 0
        self.assertTrue(self.p.close())
        self.assertEqual(self.epoch, 4)

    def test_task_closing_never_signals_ready(self):
        self.status = "closed"
        with self.assertRaisesRegex(team.Stop, "task_not_ready"):
            self.p.snapshot()


if __name__ == "__main__":
    unittest.main()
