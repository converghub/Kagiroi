"""Local model lifecycle, with process and transport boundaries replaced in every test."""
from __future__ import annotations

import copy
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import types
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("team_model", Path(__file__).parents[1] / "team_model.py")
team = importlib.util.module_from_spec(spec)
spec.loader.exec_module(team)

PRIVATE = "private-do-not-log"
PROMPT = "保存済みの候補を確認してほしい。"
SUCCESS = {
    "choices": [{"finish_reason": "stop", "message": {
        "role": "assistant", "content": "確認できました。", "reasoning_content": PRIVATE}}],
    "id": "chatcmpl-T1",
    "usage": {"prompt_tokens": 68, "completion_tokens": 18, "ignored": PRIVATE},
}


class InferenceTests(unittest.TestCase):
    def replace(self, obj, attr, *args, **kwargs):
        patch = mock.patch.object(obj, attr, *args, **kwargs)
        self.addCleanup(patch.stop)
        return patch.start()

    def setUp(self):
        self.program = team._MODELS["muse"]
        self.child = mock.Mock(pid=99)
        self.child.poll.return_value = None
        self.start = self.replace(team.subprocess, "Popen", return_value=self.child)
        self.ports = self.replace(team.subprocess, "run", side_effect=self.listener)
        self.connections = []
        self.connect = self.replace(team.http.client, "HTTPConnection", side_effect=self.http)
        self.timer = self.replace(team.threading, "Timer")
        self.clock = self.replace(team, "time")
        self.clock.monotonic.return_value = 100.0
        self.replies = {"/health": [(200, {"status": "ok"})]}
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.home = Path(self.scratch.name)
        self.replace(team.pwd, "getpwuid", return_value=types.SimpleNamespace(pw_dir=str(self.home)))
        (self.home / "Models").mkdir(mode=0o700)
        for model in team._MODELS.values():
            directory = self.home / "Models" / model.directory
            directory.mkdir(mode=0o700, parents=True)
            script = directory / "serve.sh"
            script.write_text("This is never executed.\n")
            script.chmod(0o700)

    def listener(self, command, **kwargs):
        self.assertEqual(command[0], "/usr/sbin/lsof")
        self.assertEqual(command[-1], "-sTCP:LISTEN")
        self.assertNotIn(PRIVATE, str(kwargs))
        if not self.start.called:
            return subprocess.CompletedProcess(command, 1, b"", b"")
        row = f"p99\nf7\nn127.0.0.1:{self.program.port}\n".encode("ascii")
        return subprocess.CompletedProcess(command, 0, row, b"")

    def http(self, host, port, timeout):
        self.assertEqual((host, port), ("127.0.0.1", self.program.port))
        self.assertLessEqual(timeout, 5)
        link = mock.Mock()
        self.connections.append(link)

        def respond():
            method, path = link.request.call_args[0]
            if path in self.replies:
                status, doc = self.replies[path].pop(0)
            elif path == "/v1/models":
                status, doc = 200, {"data": [{"id": self.program.name}, {"id": "second-alias"}]}
            else:
                self.assertEqual((method, path), ("POST", "/v1/chat/completions"))
                status, doc = 200, dict(SUCCESS, model=self.program.name)
            response = mock.MagicMock(status=status)
            response.__enter__.return_value = response
            response.read.return_value = doc if isinstance(doc, bytes) else json.dumps(doc).encode("utf-8")
            return response

        link.getresponse.side_effect = respond
        return link

    def infer(self, profile="muse", prompt=PROMPT, **options):
        self.program = team._MODELS.get(profile, self.program)
        options.setdefault("deadline", 220.0)
        return team.infer(profile, prompt, **options)

    def reject(self, code, *args, **kwargs):
        with self.assertRaises(team.ModelError) as caught:
            self.infer(*args, **kwargs)
        self.assertEqual(str(caught.exception), code)

    def test_launch_only_local_fixed_profile_and_return_only_public_fields(self):
        with mock.patch.dict(os.environ, {"API_KEY": PRIVATE, "HOME": PRIVATE, "PATH": PRIVATE,
                                          "BASH_ENV": PRIVATE, "HTTPS_PROXY": PRIVATE}):
            result = self.infer(max_tokens=64)
        model = team._MODELS["muse"]
        self.assertEqual(result, {"content": "確認できました。", "request_id": "chatcmpl-T1", "model": model.name,
                                  "usage": {"prompt_tokens": 68, "completion_tokens": 18}})
        command, kw = self.start.call_args
        self.assertEqual(command[0], [str(self.home / "Models" / model.directory / "serve.sh"), "--hermes", "medium"])
        self.assertNotIn(PRIVATE, str(kw))
        self.assertNotIn(PROMPT, str(self.start.call_args))
        self.assertEqual(set(kw["env"]), {"HOME", "PATH", "LANG"})
        self.assertTrue(kw["close_fds"] and kw["start_new_session"])
        for stream in ("stdin", "stdout", "stderr"):
            self.assertEqual(kw[stream], subprocess.DEVNULL)
        self.assertEqual([c.request.call_args[0][1] for c in self.connections],
                         ["/health", "/v1/models", "/v1/chat/completions"])
        body = json.loads(self.connections[-1].request.call_args[1]["body"])
        self.assertEqual(body, dict(model=model.name, messages=[dict(role="user", content=PROMPT)],
                                    max_tokens=64, stream=False, temperature=0.3))
        for c in self.connections:
            self.assertEqual(c.auto_open, 0)
            c.close.assert_called_once()
        self.child.terminate.assert_called_once()
        self.child.wait.assert_called_once()
        self.child.kill.assert_not_called()

    def test_wait_out_loading_before_qwen_reply(self):
        self.replies["/health"].insert(0, (503, {}))
        self.assertEqual(self.infer("qwen")["model"], "Qwen4-35B-A3B-Enpitsu-JA-v2.1")
        self.assertEqual(self.start.call_args[0][0][1:], ["fast"])
        self.clock.sleep.assert_called_once()
        self.assertEqual(self.connect.call_count, 4)

    def test_bad_input_never_starts_a_program(self):
        for args in ({"profile": "whatever; exit"}, {"prompt": " "}, {"prompt": "長" * 50_000},
                     {"deadline": float("nan")}, {"deadline": float("inf")}, {"max_tokens": True},
                     {"max_tokens": 0}, {"max_tokens": 16385}):
            self.reject("model_bad_input", **args)
        self.reject("model_timeout", deadline=50)
        self.start.assert_not_called()
        self.connect.assert_not_called()

    def test_reject_untrusted_launcher(self):
        script = self.home / "Models" / self.program.directory / "serve.sh"
        script.chmod(0o777)
        self.reject("model_launcher_untrusted")
        script.unlink()
        script.symlink_to(self.home / "Models" / team._MODELS["qwen"].directory / "serve.sh")
        self.reject("model_launcher_untrusted")
        self.start.assert_not_called()

    def test_existing_port_is_not_used_or_stopped(self):
        self.ports.side_effect = [subprocess.CompletedProcess([], 1, b"", b""),
                                  subprocess.CompletedProcess([], 0, b"p81\nn127.0.0.1:8081\n", b"")]
        self.reject("model_port_busy", "qwen")
        self.start.assert_not_called()
        self.connect.assert_not_called()
        self.child.terminate.assert_not_called()

    def test_listener_check_fails_closed(self):
        for rc, out, err in [(1, b"", PRIVATE.encode()), (2, b"", b""), (0, b"", b""),
                             (0, b"n127.0.0.1:29452\n", b"")]:
            self.ports.side_effect = [subprocess.CompletedProcess([], rc, out, err)]
            self.reject("model_listener_check_failed")
        self.start.assert_not_called()

    def test_process_replaced_just_before_sending_prompt(self):
        def replaced(argv, **kwargs):
            if len(self.connections) == 3:
                return subprocess.CompletedProcess(argv, 0, b"p123\nn127.0.0.1:29452\n", b"")
            return self.listener(argv, **kwargs)

        self.ports.side_effect = replaced
        self.reject("model_listener_mismatch")
        self.connections[-1].request.assert_not_called()
        self.child.terminate.assert_called_once()

    def test_wildcard_listener_rejected_even_for_our_pid(self):
        self.ports.side_effect = [subprocess.CompletedProcess([], 1, b"", b""),
                                  subprocess.CompletedProcess([], 0, b"p99\nn*:29452\n", b"")]
        self.reject("model_listener_mismatch")
        self.connect.assert_not_called()
        self.child.terminate.assert_called_once()

    def test_exited_child_is_not_signalled(self):
        self.child.poll.return_value = 1
        self.reject("model_exited")
        self.child.terminate.assert_not_called()
        self.connect.assert_not_called()

    def test_terminal_closure_while_spawning_reaps_child(self):
        def interrupt(*args, **kwargs):
            team.signal.raise_signal(team.signal.SIGHUP)
            return self.child
        original = team.signal.getsignal(team.signal.SIGHUP)
        self.start.side_effect = interrupt
        with self.assertRaises(KeyboardInterrupt):
            self.infer()
        self.assertEqual(team.signal.getsignal(team.signal.SIGHUP), original)
        self.child.terminate.assert_called_once()
        self.connect.assert_not_called()

    def test_owner_cancel_and_stubborn_child(self):
        self.connect.side_effect = KeyboardInterrupt
        self.child.wait.side_effect = [subprocess.TimeoutExpired("unused", 8), 0]
        with self.assertRaises(KeyboardInterrupt):
            self.infer()
        self.child.terminate.assert_called_once()
        self.child.kill.assert_called_once()
        self.assertEqual(self.child.wait.call_count, 2)

    def test_deadline_during_inference_and_shutdown_deadline(self):
        self.connect.side_effect = TimeoutError(PRIVATE)
        self.reject("model_timeout")
        self.child.terminate.assert_called_once()
        self.start.reset_mock()
        self.child.wait.side_effect = subprocess.TimeoutExpired(PRIVATE, 5)
        self.reject("model_stop_unconfirmed")

    def test_interrupt_during_cleanup_still_reaps_process(self):
        self.child.wait.side_effect = [KeyboardInterrupt, 0]
        with self.assertRaises(KeyboardInterrupt):
            self.infer()
        self.child.kill.assert_called_once()
        self.assertEqual(self.child.wait.call_count, 2)

    def test_success_returned_too_late_is_not_reported(self):
        def delayed(**kwargs):
            self.clock.monotonic.return_value = 225.0
            return 0

        self.child.wait.side_effect = delayed
        self.reject("model_timeout")

    def test_reject_redirect_wrong_model_and_error_before_prompt(self):
        for status, value, failure in (
                (302, {}, "model_http_error"), (500, PRIVATE, "model_http_error"),
                (200, {"data": [{"id": PRIVATE}]}, "model_not_listed"),
                (200, b"x" * (team._MAX_BODY + 1), "model_response_too_large"),
                (200, b'{"test":1,"test":1}', "model_bad_response"),
                (200, PRIVATE.encode(), "model_io_error")):
            self.start.reset_mock()
            self.replies["/health"] = [(200, {"status": "ok"})]
            self.replies["/v1/models"] = [(status, value)]
            self.reject(failure)
            self.child.wait.assert_called_once()
        self.assertTrue(all(c.request.call_args[0][0] == "GET" for c in self.connections))

    def test_invalid_generations_never_leak_reply(self):
        base = dict(SUCCESS, model=self.program.name)
        for path, value in (
                (("id",), PRIVATE + "\n"), (("model",), PRIVATE), (("usage",), None),
                (("usage", "completion_tokens"), True), (("usage", "prompt_tokens"), 0),
                (("choices",), []), (("choices", 0, "finish_reason"), "length"),
                (("choices", 0, "message", "content"), " "), (("choices", 0, "message", "role"), "user"),
                (("choices", 0, "message", "content"), "x" * (team._MAX_TEXT + 1)),
                (("choices", 0, "message", "tool_calls"), [PRIVATE])):
            answer = copy.deepcopy(base)
            parent = answer
            for key in path[:-1]:
                parent = parent[key]
            parent[path[-1]] = value
            with self.assertRaises(team.ModelError) as caught:
                team._reply(answer, self.program, 4096)
            self.assertNotIn(PRIVATE, str(caught.exception))


if __name__ == "__main__":
    unittest.main()
