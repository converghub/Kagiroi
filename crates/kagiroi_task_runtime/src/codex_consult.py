"""One fresh Codex CLI turn, admitted by the resident Task dispatcher.

The signed-in CLI opens its own credential at its usual location. Its files
are invisible to model tools. This adapter never reads a token or user config.
"""
import json
import os
from pathlib import Path
import re
import selectors
import stat
import subprocess
import sys
import time
import uuid

DISABLED = (
    "shell_tool", "unified_exec", "shell_snapshot", "code_mode_host", "apps", "plugins",
    "remote_plugin", "browser_use", "browser_use_external", "browser_use_full_cdp_access",
    "in_app_browser", "computer_use", "image_generation", "multi_agent", "hooks", "memories",
    "tool_suggest", "view_image", "skill_search", "skill_mcp_dependency_install", "workspace_dependencies",
)
# The model has no environment tools that can run programs. At the OS boundary
# even the native CLI may not exec another program or read personal/project
# files. Only its own authenticated runtime can open the exact login.
PROFILE = """(version 1)
(allow default)
(deny file-read-data)
(allow file-read-data (subpath "/System") (subpath "/usr/lib") (subpath "/usr/share")
  (subpath "/dev") (subpath "/private/etc") (subpath "/Library/Apple")
  (subpath "/Library/Preferences") (literal "/") (literal "/Volumes")
  (literal (param "CLI")) (literal (param "AUTH")) (literal (param "MODELS"))
  (subpath (param "PRIVATE")))
(deny file-write*)
(allow file-write* (subpath (param "PRIVATE")))
(allow file-write-data (literal "/dev/null"))
(deny process-exec)
(allow process-exec (literal (param "CLI")))"""


def parse(stream):
    session = None
    advice = None
    finished = started = False
    for line in stream.splitlines():
        frame = json.loads(line)
        kind = frame.get("type")
        if finished:
            raise ValueError("extra_event")
        if kind == "thread.started" and session is None and not started:
            session = str(uuid.UUID(frame["thread_id"]))
        elif kind == "item.completed" and session and not started and frame["item"].get("type") == "error":
            # These are CLI startup notices, before any turn. In both cases
            # the host capability was disabled by this adapter. All other
            # error events and every tool item still invalidate the reply.
            notice = frame["item"].get("message", "")
            if not (notice.startswith("Under-development features enabled: skip_host_skill_discovery. ")
                    or notice.startswith("Code Mode is unavailable because code-mode host is disabled.")):
                raise ValueError("unexpected_startup_notice")
        elif kind == "turn.started" and session and not started:
            started = True
        elif kind in ("item.started", "item.updated", "item.completed") and started:
            item = frame["item"]
            if item.get("type") not in ("reasoning", "agent_message"):
                raise ValueError("unexpected_tool_or_action")
            if kind == "item.completed" and item["type"] == "agent_message":
                if advice is not None:
                    raise ValueError("extra_message")
                advice = json.loads(item["text"])
        elif kind == "turn.completed" and started and advice:
            finished = True
        else:
            raise ValueError("incomplete_or_unknown_event")
    if not finished or set(advice) != {"measurement", "hypothesis", "expected_result", "uncertainty"}:
        raise ValueError("invalid_advice")
    if advice["measurement"] not in ("read_boot_image_id", "read_installed_build_id"):
        raise ValueError("invalid_measurement")
    if not all(isinstance(advice[k], str) and advice[k].strip() and len(advice[k].encode()) <= 512
               for k in ("hypothesis", "expected_result", "uncertainty")):
        raise ValueError("invalid_text")
    return dict(advice, session_id=session)


def _turn(request_path):
    packet = json.loads(request_path.read_bytes())
    cwd = Path.cwd()
    cli = Path(packet["codex_executable"])
    home = Path(os.environ["HOME"])
    state = home / ".codex"
    private = cwd / "cli"
    private.mkdir(mode=0o700)
    if (not re.fullmatch("[0-9a-f]{64}", packet["expected"])
            or packet["observed"] is not None and not re.fullmatch("[0-9a-f]{64}", packet["observed"])):
        raise ValueError("invalid_observation")
    wrapper = ["/usr/bin/sandbox-exec", "-D", "CLI=" + str(cli), "-D", "AUTH=" + str(state / "auth.json"),
               "-D", "MODELS=" + str(state / "models_cache.json"), "-D", "PRIVATE=" + str(private),
               "-p", PROFILE, str(cli)]
    # Native CLI state lives on the fixed work image. Its login is opened by
    # the CLI itself through this read-only reference. No credential bytes
    # enter this program, its argv, the model input, or the Task journal.
    profile_home = private / "profile"
    profile_home.mkdir(mode=0o700)
    auth_file = state / "auth.json"
    meta = auth_file.lstat()
    if not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid() or meta.st_mode & 0o077:
        raise ValueError("invalid_login_file")
    (profile_home / "auth.json").symlink_to(auth_file)
    (profile_home / "models_cache.json").symlink_to(state / "models_cache.json")
    env = {"CODEX_HOME": str(profile_home), "HOME": str(home), "PATH": "/usr/bin:/bin", "TMPDIR": str(private),
           "LANG": "en_US.UTF-8", "CODEX_SQLITE_HOME": str(private)}
    auth_wrapper = wrapper.copy()
    auth_wrapper[-2] += " (deny network*)"
    auth = subprocess.run([*auth_wrapper, "login", "status"], env=env, cwd="/", capture_output=True,
                          stdin=subprocess.DEVNULL, timeout=10)
    if auth.returncode or b"Logged in using ChatGPT" not in (auth.stdout + auth.stderr).splitlines():
        print(json.dumps({"not_sent": "codex_subscription_login_unavailable"}))
        return
    argv = [*wrapper, "exec", "--ephemeral", "--json", "--ignore-rules", "--ignore-user-config",
            "--skip-git-repo-check", "--color", "never", "-C", "/", "-m", "gpt-6.2-sol"]
    for setting in ('approval_policy="never"', 'project_doc_max_bytes=0', 'web_search="disabled"',
                    'model_reasoning_effort="low"', 'history.persistence="none"', 'analytics.enabled=false',
                    'feedback.enabled=false', 'default_permissions="consultation"',
                    'permissions.consultation.filesystem={":root"="none"}',
                    'permissions.consultation.network.enabled=false',
                    'log_dir=' + json.dumps(str(private)),
                    'sqlite_home=' + json.dumps(str(private))):
        argv += ["-c", setting]
    argv += ["--enable", "skip_host_skill_discovery"]
    for flag in DISABLED:
        argv += ["--disable", flag]
    prompt = ("Diagnose the build identifier mismatch or missing display in this observation. Give one hypothesis and one "
              "discriminating measurement. Use no tools. Reply with a single JSON object with exactly "
              "hypothesis, measurement, expected_result, uncertainty. Write each text in under 100 characters. "
              "measurement must be read_boot_image_id or read_installed_build_id.\n"
              + json.dumps({"expected_build_sha256": packet["expected"], "observed_build_sha256": packet["observed"]}))
    (cwd / "ready").touch(exist_ok=False)
    while not (cwd / "permit").exists() and time.time() * 1000 < packet["deadline_ms"]:
        time.sleep(.02)
    seconds = (packet["deadline_ms"] - time.time() * 1000) / 1000
    if seconds <= 0:
        print(json.dumps({"not_sent": "deadline_passed_before_send"}))
        return
    # A single CLI invocation. Errors, stream loss and a missing final turn
    # are outcome unknown. Never repeat the invocation or resume a thread.
    until = time.monotonic() + seconds
    with (private / "events").open("xb") as events, selectors.DefaultSelector() as selector:
        child = subprocess.Popen([*argv, "--", "-"], env=env, cwd="/", stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            child.stdin.write(prompt.encode())
            child.stdin.close()
            selector.register(child.stdout, selectors.EVENT_READ)
            while selector.select(max(0, until - time.monotonic())):
                chunk = os.read(child.stdout.fileno(), 8192)
                if not chunk:
                    break
                if events.tell() + len(chunk) > 64 * 1024:
                    raise ValueError("codex_output_limit")
                events.write(chunk)
            else:
                raise ValueError("codex_turn_deadline")
            if child.wait(timeout=max(0, until - time.monotonic())):
                raise ValueError("codex_turn_unconfirmed")
            events.flush()
            os.fsync(events.fileno())
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()
            child.stdout.close()
    print(json.dumps({"advice": parse((private / "events").read_bytes())}))


def main(request_path):
    try:
        _turn(request_path)
    finally:
        link = Path.cwd() / "cli/profile/auth.json"
        if link.is_symlink():
            link.unlink()


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]))
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        sys.exit(1)
