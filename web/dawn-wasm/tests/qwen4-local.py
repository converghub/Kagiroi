"""Offline contract tests of the local Qwen4 bridge. No model is started."""
import importlib.util
import json
from pathlib import Path
import unittest
from unittest.mock import patch


LOCAL = Path(__file__).resolve().parent.parent / "local"
SPEC = importlib.util.spec_from_file_location("qwen", LOCAL / "kagiroi_qwen4.py")
Q = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(Q)


# The first sample was observed on the Dawn 1,024-reply replay.
# Vary the attainable savings, not the prompt, in the following controls.
SAMPLE = dict(kernel=138346393, kernelSites=24, kernelGain=999912,
              orchestrator=1000419, orchestratorSites=113, orchestratorGain=0)
SOURCE = json.dumps(SAMPLE)
RULE = dict(limit=5, priority="input")


def emit(name, output, more=None):
    message = dict(role="assistant", content=output, **(more or {}))
    if name.startswith("qwen4:"):
        return dict(message=message, model=name, done=True, done_reason="stop", prompt_eval_count=192, eval_count=13)
    return dict(choices=[dict(message=message, finish_reason="stop")], model=name,
                usage=dict(prompt_tokens=192, completion_tokens=13))


class Contract(unittest.TestCase):
    def test_model_only_sees_numeric_observation(self):
        for engine, (port, name) in Q.ENGINES.items():
            history = []

            def server(p, route, body, timeout):
                history.append(route)
                self.assertEqual(p, port)
                if body is None:
                    return {"data": [{"id": name}], "models": [{"name": name, "digest": "4"*64, "size": 36*10**9}]}
                self.assertEqual(body["model"], name)
                self.assertEqual(set(m["role"] for m in body["messages"]), {"system", "user"})
                self.assertEqual(body["messages"][-1]["content"],
                                 "Kernel cost 138346393 sites 24. Orchestrator cost 1000419 sites 113.\n"
                                 "Savings:\nkernel = 999912\norchestrator = 0")
                self.assertFalse(body["stream"])
                self.assertNotIn("tools", body)
                return emit(name, json.dumps(RULE))

            with patch.object(Q, "request", server):
                value, stats = Q.consult(engine, SOURCE)
                self.assertEqual(json.loads(value), {**RULE, "focus": "kernel", "observation": SAMPLE, "engine": engine})
                self.assertEqual(stats["engine"], engine)
                self.assertEqual(history, ["/api/tags", "/api/chat", "/api/tags"] if name.startswith("qwen4:")
                                 else ["/v1/models", "/v1/chat/completions", "/v1/models"])

    def test_no_invalid_input_passes(self):
        with patch.object(Q, "request", side_effect=AssertionError):
            for v in [{**SAMPLE, "file": 1}, {**SAMPLE, "kernelSites": True},
                      {**SAMPLE, "kernelGain": 10**9+1}, {**SAMPLE, "kernelSites": 0}]:
                self.assertRaises(ValueError, Q.consult, "mlx", json.dumps(v))

    def test_response_never_becomes_a_command_or_an_identity(self):
        name = Q.ENGINES["mlx"][1]
        with patch.object(Q, "inspect", return_value=(name, "4"*64)):
            for result in [
                emit(name, json.dumps({**RULE, "url": "/"})),
                emit(name, json.dumps({**RULE, "priority": "optimize"})),
                emit(name, json.dumps({**RULE, "focus": "kernel"})),
                emit(name, '{"priority":"input","limit":3,"limit":7}'),
                *(emit(name, json.dumps({**RULE, "limit": wrong}))
                  for wrong in [True, 0, 6, 8, 3.0, "3", None]),
                emit(name, json.dumps({"focus": "kernel", "priority": "optimize"})),
                emit(name, '{"focus":"both","focus":"kernel","priority":"input"}'),
                emit(name, json.dumps(RULE), {"tool_calls": [{"name": "test"}]}),
                emit("qwen4:other", json.dumps(RULE)), emit(name, "x"*300), {},
                {**emit(name, json.dumps(RULE)), "done_reason": "length"},
                {**emit(name, json.dumps(RULE)), "done": False}
            ]:
                with patch.object(Q, "request", return_value=result):
                    self.assertRaises(ValueError, Q.consult, "mlx", SOURCE)
            with patch.object(Q, "request", side_effect=AssertionError):
                self.assertRaises(ValueError, Q.consult, "mlx", SOURCE, (name, "a"*64))

    def test_no_fallback_to_remote_or_other_weights(self):
        name = Q.ENGINES["mlx"][1]
        base = {"name": name, "digest": "4"*64, "size": 36*10**9}
        for rows in ([], [base, base], [{**base, "name": "old"}],
                     [{**base, "remote_host": "cloud"}], [{**base, "remote_model": "remote"}]):
            with patch.object(Q, "request", return_value={"models": rows}):
                self.assertRaises(ValueError, Q.inspect, "mlx")


if __name__ == "__main__":
    unittest.main()
