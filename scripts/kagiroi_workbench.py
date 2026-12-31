#!/usr/bin/env python3
"""Starts the placed work server in this terminal and ends it with Ctrl+C.

It runs the server binary of one placement through this checkout's broker, in
the foreground, with the residents' entrance on this Mac only (T0). It builds
nothing, installs nothing, opens no page and leaves nothing running: the server
ends with its own time, and an interrupt ends it in order. `--public-url`,
`--relay-secret-file` and `--claude-api-key-file` are handed to the server as
they are; none is created or read here. Without the last one Claude stays off.

What the person sees is the server's own (the terminal is its standard error);
its records go to this run's directory. Standard library only.
"""

import argparse
import datetime
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
BROKER = Path("out/broker/bin/kagiroi-broker")
BINARY = "codex_app_server_host"
SERVERS = Path.home() / ".local/share/kagiroi/task-server"
STATE = Path.home() / ".local/share/kagiroi/task-state"
LANES = Path.home() / "GitHub/kagiroi-task-lanes"
RUNS = Path("out/review/claude-agent")
REQUESTS = 100_000
# The broker's own bound is longer than the server's life.
BROKER_MARGIN_S = 100

NO_BROKER = ("このcheckoutにbrokerがありません。作る手順: "
             "docs/ops/runbooks/claude-agent.md の0")
NO_BINARY = ("作業サーバーの実行ファイルがありません。作る手順: "
             "docs/ops/runbooks/claude-agent.md の1〜3")
OLD_BINARY = "この実行ファイルは古く、外部AIの入口がありません。作り直してください"
NOT_A_TERMINAL = "出力がファイルへ向いているため、登録コードは出ません"
WAITING = "起動を待っています。ほかの処理が終わるまで、かかることがあります"
# The broker queues the start behind this Mac's other work; a person at the
# terminal is told once after this long.
WAITING_AFTER_S = 5


class StartError(Exception):
    """One sentence for the person at the terminal; nothing was started."""


def arguments(argv):
    parser = argparse.ArgumentParser(
        description="作業サーバーを、この端末で起動します（Ctrl+Cで終わります）")
    parser.add_argument("--repository", type=Path, default=ROOT,
                        help="作業の対象のリポジトリ（省略時: このcheckout）")
    parser.add_argument("--state-dir", type=Path, default=STATE,
                        help="作業、許可証、記録の置き場所")
    parser.add_argument("--task-lanes-root", type=Path, default=None,
                        help="正規サイクルの作業場所（省略時: あれば既定の場所）")
    parser.add_argument("--placement", type=Path, default=None,
                        help="実行ファイルの置き場所（省略時: このcommitのもの、なければいちばん新しいもの）")
    parser.add_argument("--port", type=int, default=12081, help="作業画面の番号")
    parser.add_argument("--resident-port", type=int, default=12082, help="外部AIの入口の番号")
    parser.add_argument("--minutes", type=int, default=60, help="動かす時間（60分まで）")
    parser.add_argument("--max-parallel-runs", type=int, default=None,
                        help="同時に走らせる検証や実行の数（省略時: このMacのメモリに応じた上限）")
    parser.add_argument("--public-url", default=None,
                        help="承認ずみの公開の入口の名前（https://…）。この画面は何も公開しません")
    parser.add_argument("--relay-secret-file", type=Path, default=None,
                        help="中継の秘密のファイル。中身は読みません")
    parser.add_argument("--claude-api-key-file", type=Path, default=None,
                        help="自分のClaude APIキーのファイル（0600）。付けたときだけClaudeを使えます。中身は読みません")
    options = parser.parse_args(argv)
    ports = (options.port, options.resident_port)
    if any(not 1 <= port <= 65535 for port in ports) or ports[0] == ports[1]:
        parser.error("番号は1〜65535で、作業画面と入口で別のものにします")
    if not 1 <= options.minutes <= 60:
        parser.error("時間は1〜60分です")
    if options.max_parallel_runs is not None and options.max_parallel_runs < 1:
        parser.error("同時に走らせる数は1以上です")
    for path in (options.repository, options.state_dir, options.task_lanes_root,
                 options.placement, options.relay_secret_file, options.claude_api_key_file):
        if path is not None and not path.is_absolute():
            parser.error("場所は絶対パスで書きます")
    return options


def head(root):
    """The checkout's commit, or None where it has none."""
    asked = subprocess.run(["/usr/bin/git", "-C", str(root), "rev-parse", "HEAD"],
                           capture_output=True, text=True, check=False)
    return asked.stdout.strip() if asked.returncode == 0 else None


def placed(servers, commit):
    """The placement to start: this commit's, else the newest that has a binary."""
    if not servers.is_dir():
        return None
    if commit and (servers / commit / BINARY).is_file():
        return servers / commit
    held = [place for place in servers.iterdir() if (place / BINARY).is_file()]
    return max(held, key=lambda place: (place / BINARY).stat().st_mtime, default=None)


def binary(options, servers=SERVERS, root=ROOT):
    """The server binary to start; a StartError when there is none to use."""
    placement = options.placement or placed(servers, head(root))
    path = placement / BINARY if placement else None
    if path is None or not path.is_file() or not os.access(path, os.X_OK):
        raise StartError(NO_BINARY)
    # A binary from before the residents' entrance does not know the option:
    # its name is not in it. It is not started only to be refused.
    if b"--resident-listen" not in path.read_bytes():
        raise StartError(OLD_BINARY)
    return path


def server_command(options, path):
    """The server's own arguments. The entrance is on this Mac only, and every
    approval needs the owner's passkey."""
    command = [
        str(path), "--repository", str(options.repository), "--state-dir", str(options.state_dir),
        "--listen", f"127.0.0.1:{options.port}",
        "--resident-listen", f"127.0.0.1:{options.resident_port}",
        "--require-presence-for-all-approvals",
        "--max-requests", str(REQUESTS), "--max-wall-time-ms", str(options.minutes * 60_000),
    ]
    lanes = options.task_lanes_root or (LANES if LANES.is_dir() else None)
    if lanes is not None:
        command += ["--task-lanes-root", str(lanes)]
    # The server holds the upper bound: what this Mac's memory admits.
    if options.max_parallel_runs is not None:
        command += ["--max-parallel-runs", str(options.max_parallel_runs)]
    if options.public_url is not None:
        command += ["--resident-public-url", options.public_url]
    if options.relay_secret_file is not None:
        command += ["--resident-relay-secret-file", str(options.relay_secret_file)]
    if options.claude_api_key_file is not None:
        command += ["--claude-api-key-file", str(options.claude_api_key_file)]
    return command


def broker_command(options, path, run):
    return [
        str(BROKER), "--scope", "workbench-server",
        "--execution-class", "authority-free-local-diagnostic",
        "--timeout-secs", str(options.minutes * 60 + BROKER_MARGIN_S),
        "--artifact-dir", str(run), "--", *server_command(options, path),
    ]


def run_directory(root):
    """A new directory for this run's records, under the ignored out/."""
    stamp = datetime.datetime.now().strftime("%Y%m%dT%H%M%S")
    for attempt in range(100):
        run = RUNS / (f"{stamp}-workbench" if attempt == 0 else f"{stamp}-workbench-{attempt}")
        (root / RUNS).mkdir(parents=True, exist_ok=True)
        try:
            (root / run).mkdir(mode=0o700)
            return run
        except FileExistsError:
            continue
    raise StartError("記録の置き場所を作れません")


def server_process(broker):
    """The server the broker started: its child that runs the binary."""
    listed = subprocess.run(["/bin/ps", "-axo", "pid=,ppid=,comm="],
                            capture_output=True, text=True, check=False).stdout
    for line in listed.splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3 and fields[1] == str(broker) and Path(fields[2]).name == BINARY:
            return int(fields[0])
    return None


def ask_to_end(broker):
    """The server ends in order; with none started yet, the broker is ended."""
    server = server_process(broker.pid)
    try:
        if server is not None:
            os.kill(server, signal.SIGTERM)
        else:
            broker.terminate()
    except ProcessLookupError:
        pass


def wait_for_end(broker, asked, stderr):
    """Waits for the broker. `asked` is the list the signals were noted in:
    the first asks the server to end in order, the second ends the broker."""
    answered = 0
    told_at = time.monotonic() + WAITING_AFTER_S if stderr.isatty() else None
    while broker.poll() is None:
        if told_at is not None and time.monotonic() >= told_at:
            told_at = None
            if server_process(broker.pid) is None:
                print(WAITING, file=stderr, flush=True)
        if len(asked) > answered:
            answered += 1
            if answered == 1:
                if stderr.isatty():
                    # After the ^C the terminal wrote.
                    print(file=stderr, flush=True)
                ask_to_end(broker)
            else:
                broker.terminate()
        time.sleep(0.1)
    return broker.returncode


def start(options, servers=SERVERS, root=ROOT, stderr=sys.stderr):
    if not (root / BROKER).is_file():
        raise StartError(NO_BROKER)
    path = binary(options, servers, root)
    if not stderr.isatty():
        print(NOT_A_TERMINAL, file=stderr, flush=True)
    run = run_directory(root)
    asked = []
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, lambda received, _frame: asked.append(received))
    with open(root / run / "server.jsonl", "xb", opener=private) as records:
        # A session of its own: the terminal's interrupt reaches this script
        # only, which asks the server to end in order.
        broker = subprocess.Popen(broker_command(options, path, run), cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=records,
                                  start_new_session=True)
        code = wait_for_end(broker, asked, stderr)
    if code != 0 and not asked:
        print(f"記録: {run}", file=stderr, flush=True)
    return 0 if code == 0 else 1


def private(path, flags):
    return os.open(path, flags, 0o600)


def main(argv=None):
    try:
        return start(arguments(argv))
    except StartError as error:
        print(error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
