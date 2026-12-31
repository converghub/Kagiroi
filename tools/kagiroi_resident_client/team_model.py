"""One local inference for a resident. Python 3.9+, standard library only.

The owner supplies the two foreground launchers in their own ~/Models. Each
must exec its offline llama-server in place. Neither the Task nor the caller
chooses a command, an address, a credential or a process to stop.
"""
from __future__ import annotations

import http.client
import json
import math
import os
from pathlib import Path
import pwd
import re
import signal
import socket
from contextlib import contextmanager
import stat
import subprocess
import threading
import time
from typing import NamedTuple


class ModelError(Exception):
    """A fixed reason that may be reported to the resident. No reply excerpts."""


class _Model(NamedTuple):
    directory: str
    arguments: tuple[str, ...]
    port: int
    name: str


_MODELS = {
    "muse": _Model("Muse-Glimmer-1.5-30B", ("--hermes", "medium"), 29452, "Muse-Glimmer-1.5-30B"),
    "qwen": _Model("Qwen4-35B-A3B", ("fast",), 29451, "Qwen4-35B-A3B-Enpitsu-JA-v2.1"),
}
_HOST = "127.0.0.1"
_MAX_TEXT = 128 * 1024
_MAX_BODY = 2 * 1024 * 1024
_ENV = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8"}


def _remaining(deadline):
    left = deadline - time.monotonic()
    if left <= 0:
        raise ModelError("model_timeout")
    return left


def _launcher(model):
    # Do not take HOME, PATH or shell startup files from the invoking client.
    uid = os.getuid()
    home = Path(pwd.getpwuid(uid).pw_dir)
    root = home / "Models"
    script = root / model.directory / "serve.sh"
    for path in (root, script.parent, script):
        info = path.lstat()
        kind = stat.S_ISREG if path == script else stat.S_ISDIR
        if not kind(info.st_mode) or info.st_uid != uid or info.st_mode & 0o022:
            raise ModelError("model_launcher_untrusted")
    return script, {**_ENV, "HOME": str(home)}


def _listeners(port, deadline):
    """macOS lsof reports no match as exit 1 without diagnostics."""
    result = subprocess.run(
        ["/usr/sbin/lsof", "-nP", "-Fpn", f"-iTCP:{port}", "-sTCP:LISTEN"],
        env=_ENV, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        timeout=min(5, _remaining(deadline)),
    )
    if result.returncode == 1 and not result.stdout and not result.stderr:
        return set()
    if result.returncode or result.stderr:
        raise ModelError("model_listener_check_failed")
    found, pid = set(), None
    for line in result.stdout.decode("ascii").splitlines():
        if line.startswith("p") and line[1:].isdecimal():
            pid = int(line[1:])
        elif line.startswith("n") and pid is not None:
            found.add((pid, line[1:]))
        elif not line.startswith("f"):
            raise ModelError("model_listener_check_failed")
    if not found:
        raise ModelError("model_listener_check_failed")
    return found


def _owned(child, model, deadline):
    if child.poll() is not None:
        raise ModelError("model_exited")
    listeners = _listeners(model.port, deadline)
    if listeners and listeners != {(child.pid, f"{_HOST}:{model.port}")}:
        raise ModelError("model_listener_mismatch")
    return bool(listeners) and child.poll() is None


def _expire(sock):
    # A socket read timeout alone does not cap a slowly trickling body.
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


def _unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ModelError("model_bad_response")
        result[key] = value
    return result


def _request(child, model, deadline, path, payload=None):
    # Connect first, then recheck ownership BEFORE sending any data on this
    # socket. HTTPConnection neither follows redirects nor uses proxy settings.
    conn = http.client.HTTPConnection(_HOST, model.port, timeout=min(5, _remaining(deadline)))
    timer = None
    try:
        conn.connect()
        conn.auto_open = 0
        if not _owned(child, model, deadline):
            raise ModelError("model_listener_lost")
        left = _remaining(deadline)
        conn.sock.settimeout(left)
        timer = threading.Timer(left, _expire, args=(conn.sock,))
        timer.daemon = True
        timer.start()
        if payload is None:
            conn.request("GET", path)
        else:
            conn.request("POST", path, body=payload, headers={"Content-Type": "application/json"})
        with conn.getresponse() as response:
            if path == "/health" and response.status == 503:
                return None
            if response.status != 200:
                raise ModelError("model_http_error")
            raw = response.read(_MAX_BODY + 1)
        if len(raw) > _MAX_BODY:
            raise ModelError("model_response_too_large")
        _remaining(deadline)
        if child.poll() is not None:
            raise ModelError("model_exited")
        result = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique)
        if not isinstance(result, dict):
            raise ModelError("model_bad_response")
        return result
    finally:
        if timer:
            timer.cancel()
        conn.close()


def _ready(child, model, deadline):
    while True:
        if _owned(child, model, deadline):
            health = _request(child, model, deadline, "/health")
            if health is not None:
                if health.get("status") != "ok":
                    raise ModelError("model_unhealthy")
                listing = _request(child, model, deadline, "/v1/models").get("data")
                if not isinstance(listing, list) or not any(
                    isinstance(entry, dict) and entry.get("id") == model.name for entry in listing
                ):
                    raise ModelError("model_not_listed")
                return
        time.sleep(min(0.5, _remaining(deadline)))


def _reply(value, model, limit):
    if value.get("model") != model.name:
        raise ModelError("model_identity_mismatch")
    choices = value.get("choices")
    if not isinstance(choices, list) or len(choices) != 1 or not isinstance(choices[0], dict):
        raise ModelError("model_bad_response")
    if choices[0].get("finish_reason") != "stop":
        raise ModelError("model_incomplete")
    message = choices[0].get("message")
    if (not isinstance(message, dict) or message.get("role") != "assistant"
            or message.get("tool_calls") or message.get("function_call") or message.get("refusal")):
        raise ModelError("model_bad_message")
    text, identity, usage = message.get("content"), value.get("id"), value.get("usage")
    if not isinstance(text, str) or not text.strip() or len(text.encode("utf-8")) > _MAX_TEXT:
        raise ModelError("model_bad_content")
    if not isinstance(identity, str) or not re.fullmatch(r"[A-Za-z0-9._:-]{1,160}", identity):
        raise ModelError("model_bad_request_id")
    counts = {}
    for key, maximum in (("prompt_tokens", 65536), ("completion_tokens", limit)):
        count = usage.get(key) if isinstance(usage, dict) else None
        if type(count) is not int or not 0 < count <= maximum:
            raise ModelError("model_bad_usage")
        counts[key] = count
    return {"content": text, "model": model.name, "request_id": identity, "usage": counts}


def _force_stop(child):
    try:
        child.kill()
        child.wait(timeout=5)
    except (subprocess.TimeoutExpired, OSError):
        raise ModelError("model_stop_unconfirmed") from None


def _stop(child):
    # Both launchers exec in place. Never use a PID obtained from a socket.
    if child.poll() is None:
        try:
            child.terminate()
            child.wait(timeout=8)
        except subprocess.TimeoutExpired:
            _force_stop(child)
        except BaseException:
            # An owner cancellation can also arrive during graceful shutdown.
            _force_stop(child)
            raise


@contextmanager
def _launch_window():
    # Defer terminal cancellation until the caller owns the child and its
    # finally handler. Do not pass a blocked signal mask to the executable.
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    previous, pending = {}, []
    try:
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            previous[sig] = signal.signal(sig, lambda *_: pending.append(True))
        yield
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
        if pending:
            raise KeyboardInterrupt


def infer(profile: str, prompt: str, *, deadline: float, max_tokens: int = 4096) -> dict:
    """Run a single named model until the absolute monotonic deadline, then reap it."""
    if (type(profile) is not str or profile not in _MODELS or type(prompt) is not str
            or not prompt.strip() or len(prompt) > _MAX_TEXT
            or type(max_tokens) is not int or not 1 <= max_tokens <= 16384
            or type(deadline) not in (float, int) or not 0 < deadline < math.inf):
        raise ModelError("model_bad_input")
    deadline = min(deadline, time.monotonic() + 900)
    model = _MODELS[profile]
    try:
        if len(prompt.encode("utf-8")) > _MAX_TEXT:
            raise ModelError("model_bad_input")
        _remaining(deadline)
        script, environment = _launcher(model)
        # Qwen's launcher also probes its legacy port. Leave existing servers alone.
        for port in ((model.port, 8081) if profile == "qwen" else (model.port,)):
            if _listeners(port, deadline):
                raise ModelError("model_port_busy")
        _remaining(deadline)
        child = None
        try:
            with _launch_window():
                child = subprocess.Popen(
                    [str(script), *model.arguments], cwd=script.parent, env=environment,
                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    start_new_session=True, close_fds=True,
                )
            _ready(child, model, min(deadline, time.monotonic() + 180))
            request = {"model": model.name, "messages": [{"role": "user", "content": prompt}],
                       "max_tokens": max_tokens, "temperature": 0.3, "stream": False}
            data = json.dumps(request, ensure_ascii=False).encode("utf-8")
            reply = _request(child, model, deadline, "/v1/chat/completions", data)
            result = _reply(reply, model, max_tokens)
        finally:
            if child is not None:
                _stop(child)
        _remaining(deadline)
        return result
    except (TimeoutError, subprocess.TimeoutExpired):
        raise ModelError("model_timeout") from None
    except (OSError, KeyError, ValueError, RecursionError, http.client.HTTPException):
        raise ModelError("model_io_error") from None
