"""Opt-in Qwen4 resident. A loopback model can rank local experiments.
No model installation, shell, custom URL, text field or tool invocation.
Only canonical counters reach the model. Bindings are checked before use.
"""
import http.client
import json
import time
from contextlib import closing

# The operator selects an installed server at startup. The page never selects
# a URL, model, daemon command or file. Use separate ports for test profiles.
ENGINES = {
    "mlx": (11434, "qwen4:35b-a3b-nvfp4"),
    "dflash2": (11435, "qwen4:35b-a3b-dflash2-nvfp4"),
    "strata": (29546, "qwen4-35b-a3b-ultra"),
    "omlx": (29451, "Qwen4-35B-A3B-oQ4e-mtp"),
}
FOCUS = ("kernel", "orchestrator", "both")
PRIORITY = ("input", "space", "balance")
PROMPT = (
    "Plan a Kagiroi optimizer experiment. Set a priority (input, space or balance) and an "
    "edit limit (3, 5 or 7) using the cost, sites and savings. Return a single raw JSON "
    "object (no Markdown or code fences) with keys priority and limit."
)


def focus(sample):
    # Exact integer ordering belongs to the compiler. The resident chooses
    # a tradeoff and how many edits to test, even for equal savings.
    k, o = sample["kernelGain"], sample["orchestratorGain"]
    return "both" if k == o else "kernel" if k > o else "orchestrator"


def question(sample):
    return (f"Kernel cost {sample['kernel']} sites {sample['kernelSites']}. "
            f"Orchestrator cost {sample['orchestrator']} sites {sample['orchestratorSites']}.\n"
            f"Savings:\nkernel = {sample['kernelGain']}\norchestrator = {sample['orchestratorGain']}")


def unique(items):
    if len(dict(items)) != len(items):
        raise ValueError("duplicate model response field")
    return dict(items)


def profile(body):
    sample = json.loads(body, object_pairs_hook=unique)
    targets = ("kernel", "orchestrator")
    keys = {n + field for n in targets for field in ("", "Sites", "Gain")}
    if (type(sample) is not dict or set(sample) != keys
            or any(type(v) is not int or v < 0 or v > (10**6 if k.endswith("Sites") else 10**9)
                   for k, v in sample.items())
            or not any(sample[n] for n in targets) or not any(sample[n+"Sites"] for n in targets)
            or any(sample[n+"Gain"] > sample[n] or not sample[n+"Sites"] and sample[n+"Gain"]
                   for n in targets)):
        raise ValueError("invalid compiler sample")
    return json.dumps(sample, sort_keys=True, separators=(",", ":")).encode("ascii")


def request(port, path, body, timeout):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)) as conn:
        data = None if body is None else json.dumps(body, ensure_ascii=True, allow_nan=False)
        conn.request("GET" if data is None else "POST", path, data, {"Content-Type": "application/json"})
        response = conn.getresponse()
        if response.status != 200 or response.getheader("Content-Encoding"):
            raise ValueError("offline model unavailable")
        raw = response.read(65537)
    if len(raw) > 65536:
        raise ValueError("oversized model reply")
    result = json.loads(raw, object_pairs_hook=unique)
    if type(result) is not dict or "error" in result:
        raise ValueError("invalid model reply")
    return result


def inspect(engine):
    port, name = ENGINES[engine]
    if engine in ("mlx", "dflash2"):
        items = request(port, "/api/tags", None, 4)["models"]
        candidates = [row for row in items if row.get("name") == name and not row.get("remote_model")
                      and not row.get("remote_host") and row.get("size", 0) > 30_000_000_000]
        if len(candidates) == 1:
            digest = candidates[0]["digest"]
            if isinstance(digest, str) and len(digest) == 64 and all(c in "0123456789abcdef" for c in digest):
                return name, digest
    else:
        items = request(port, "/v1/models", None, 4)["data"]
        names = [row["id"] for row in items if row.get("id") == name]
        if len(names) == 1:
            return name, name
    raise ValueError("expected an installed Qwen4-35B-A3B")


def generate(engine, name, prompt, payload, tokens, deadline):
    port, expected = ENGINES[engine]
    if name != expected or time.monotonic() >= deadline:
        raise ValueError("invalid local model or timeout")
    chat = {"model": name, "messages": [{"role": "system", "content": prompt},
                                         {"role": "user", "content": payload}], "stream": False}
    remaining = deadline - time.monotonic()
    if engine in ("mlx", "dflash2"):
        chat.update(think=False, options={"temperature": 0, "num_predict": tokens, "num_ctx": 8192})
        result = request(port, "/api/chat", chat, remaining)
        if (result.get("model") != expected or result.get("done") is not True
                or result.get("done_reason") != "stop"):
            raise ValueError("incomplete local model reply")
        message = result["message"]
        usage = [result["prompt_eval_count"], result["eval_count"]]
    else:
        chat.update(temperature=0, max_tokens=tokens, chat_template_kwargs={"enable_thinking": False})
        result = request(port, "/v1/chat/completions", chat, remaining)
        choices = result["choices"]
        if (result.get("model") != expected or len(choices) != 1
                or choices[0].get("finish_reason") != "stop"):
            raise ValueError("incomplete local model reply")
        message = choices[0]["message"]
        usage = [result["usage"]["prompt_tokens"], result["usage"]["completion_tokens"]]
    if (message.get("role") != "assistant" or message.get("tool_calls") or message.get("function_call")
            or not isinstance(message.get("content"), str) or len(message["content"]) > 256
            or not all(type(x) is int and 0 <= x <= 8192 for x in usage)
            or not 0 < usage[1] <= tokens or time.monotonic() >= deadline):
        raise ValueError("unexpected local model reply")
    return message["content"], usage


def consult(engine, body, expected=None):
    sample = json.loads(profile(body))
    started = time.monotonic()
    try:
        identity = inspect(engine)
        if expected is not None and identity != expected:
            raise ValueError("model changed")
        content, usage = generate(engine, identity[0], PROMPT, question(sample), 48, started+40)
        answer = json.loads(content, object_pairs_hook=unique)
        if (type(answer) is not dict or set(answer) != {"limit", "priority"}
                or type(answer["limit"]) is not int or answer["limit"] not in (3, 5, 7)
                or answer["priority"] not in PRIORITY
                or inspect(engine) != identity):
            raise ValueError("unexpected Qwen4 proposal")
    except (TypeError, KeyError, IndexError, AttributeError, RecursionError, http.client.HTTPException) as exc:
        raise ValueError("invalid model response") from exc
    report = dict(engine=engine, model=identity[0], fingerprint=identity[1],
                  elapsed_ms=round((time.monotonic()-started)*1000, 3),
                  prompt_tokens=usage[0], output_tokens=usage[1])
    result = dict(focus=focus(sample), priority=answer["priority"], limit=answer["limit"],
                  observation=sample, engine=engine)
    return json.dumps(result, separators=(",", ":")).encode("ascii"), report
