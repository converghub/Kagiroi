#!/usr/bin/env python3
"""Measure diagnostic broker invocation wall times without invoking a shell.

The Cargo argv is trusted executable input and can itself launch code.
"""

from __future__ import annotations

import argparse
import os
import platform
import re
import stat
import subprocess
import sys
import time
import uuid
from pathlib import Path
from typing import Optional, Sequence


REPO_ROOT = Path(__file__).resolve().parent.parent
BROKER = REPO_ROOT / "out" / "broker" / "bin" / "kagiroi-broker"
SCOPE_PATTERN = re.compile(r"^[a-z0-9][a-z0-9._-]{0,63}$")
LABEL_PATTERN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
EXECUTION_CLASSES = (
    "authority-free-local-diagnostic",
    "descendant-contained",
)
MAX_REPEAT = 100
MAX_TIMEOUT_SECONDS = 86_400
LOG_WRITE_FAILURE_EXIT = 74
PROBE_ENV_ALLOWLIST = (
    "PATH",
    "HOME",
    "USERPROFILE",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
)


def positive_bounded_int(value: str, *, maximum: int, name: str) -> int:
    try:
        parsed = int(value, 10)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"{name} must be an integer") from exc
    if not 1 <= parsed <= maximum:
        raise argparse.ArgumentTypeError(
            f"{name} must be between 1 and {maximum}"
        )
    return parsed


def safe_probe(argv: Sequence[str]) -> str:
    probe_env = {
        name: os.environ[name]
        for name in PROBE_ENV_ALLOWLIST
        if name in os.environ
    }
    probe_env["RUSTUP_AUTO_INSTALL"] = "0"
    try:
        return subprocess.check_output(
            list(argv),
            cwd=REPO_ROOT,
            env=probe_env,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=10,
        ).strip()
    except (OSError, subprocess.SubprocessError) as exc:
        return f"(unavailable: {type(exc).__name__})"


def platform_descriptor() -> str:
    if hasattr(os, "uname"):
        value = os.uname()
        return "/".join(
            (
                value.sysname,
                value.release,
                value.machine,
            )
        )
    return sys.platform


def broker_argv(
    *,
    scope: str,
    execution_class: str,
    timeout_seconds: int,
    command: Sequence[str],
) -> list[str]:
    return [
        str(BROKER),
        "--scope",
        scope,
        "--execution-class",
        execution_class,
        "--timeout-secs",
        str(timeout_seconds),
        "--",
        *command,
    ]


def run_timed(argv: Sequence[str]) -> tuple[int, float]:
    start = time.perf_counter()
    completed = subprocess.run(list(argv), cwd=REPO_ROOT, check=False)
    elapsed = time.perf_counter() - start
    return completed.returncode, elapsed


def validated_log_path(raw_path: str) -> Path:
    relative = Path(raw_path)
    if relative.is_absolute() or not relative.parts:
        raise ValueError("--log must be a repository-relative path")
    if any(part in ("", ".", "..") for part in relative.parts):
        raise ValueError("--log may not contain empty, '.' or '..' components")
    if relative.parts[0] != "out":
        raise ValueError("--log must be under the repository out/ directory")
    if relative.suffix not in (".log", ".txt"):
        raise ValueError("--log must end in .log or .txt")

    lexical = REPO_ROOT / relative
    resolved = lexical.resolve(strict=False)
    try:
        resolved.relative_to(REPO_ROOT)
    except ValueError as exc:
        raise ValueError("--log must stay inside the repository") from exc
    return lexical


def _write_log_with_dir_fds(path: Path, output: str) -> None:
    relative = path.relative_to(REPO_ROOT)
    directory_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    directory_fd = os.open(REPO_ROOT, directory_flags)
    try:
        for component in relative.parts[:-1]:
            try:
                child_fd = os.open(
                    component,
                    directory_flags,
                    dir_fd=directory_fd,
                )
            except FileNotFoundError:
                os.mkdir(component, 0o700, dir_fd=directory_fd)
                child_fd = os.open(
                    component,
                    directory_flags,
                    dir_fd=directory_fd,
                )
            os.close(directory_fd)
            directory_fd = child_fd

        flags = (
            os.O_CREAT
            | os.O_WRONLY
            | os.O_NOFOLLOW
            | getattr(os, "O_NONBLOCK", 0)
        )
        fd = os.open(relative.name, flags, 0o600, dir_fd=directory_fd)
        try:
            metadata = os.fstat(fd)
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
                raise OSError("log destination must be one regular, unlinked file")
            os.fchmod(fd, 0o600)
            os.ftruncate(fd, 0)
            with os.fdopen(fd, "w", encoding="utf-8") as stream:
                fd = -1
                stream.write(output)
                stream.flush()
                os.fsync(stream.fileno())
        finally:
            if fd >= 0:
                os.close(fd)
    finally:
        os.close(directory_fd)


def secure_log_writer_available() -> bool:
    return (
        hasattr(os, "O_DIRECTORY")
        and hasattr(os, "O_NOFOLLOW")
        and os.open in os.supports_dir_fd
        and os.mkdir in os.supports_dir_fd
    )


def write_log(path: Path, output: str) -> None:
    if not secure_log_writer_available():
        raise OSError(
            "secure_dir_fd_log_writer_unavailable: "
            "this platform cannot confine --log atomically"
        )
    _write_log_with_dir_fds(path, output)


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Measure a BuildFlightBrokerV1 command. "
            "Pass trusted Cargo argv after '--'; shell command strings are not "
            "accepted by this helper."
        )
    )
    parser.add_argument(
        "--scope",
        required=True,
        help="Prefix for generated per-invocation, per-sample scope labels",
    )
    parser.add_argument(
        "--execution-class",
        required=True,
        choices=EXECUTION_CLASSES,
    )
    parser.add_argument(
        "--timeout-secs",
        default=1800,
        type=lambda value: positive_bounded_int(
            value, maximum=MAX_TIMEOUT_SECONDS, name="--timeout-secs"
        ),
    )
    parser.add_argument("--label", default="run")
    parser.add_argument(
        "--repeat",
        default=1,
        type=lambda value: positive_bounded_int(
            value, maximum=MAX_REPEAT, name="--repeat"
        ),
    )
    parser.add_argument(
        "--log",
        default="",
        help="Optional repository-relative .log/.txt output path",
    )
    parser.add_argument(
        "command",
        nargs=argparse.REMAINDER,
        help="Child command argv, preceded by --",
    )
    args = parser.parse_args(argv)

    if not SCOPE_PATTERN.fullmatch(args.scope):
        parser.error(
            "--scope must match [a-z0-9][a-z0-9._-]{0,63}"
        )
    if not LABEL_PATTERN.fullmatch(args.label):
        parser.error(
            "--label must match [A-Za-z0-9][A-Za-z0-9._-]{0,63}"
        )
    if not args.command or args.command[0] != "--" or len(args.command) == 1:
        parser.error("provide a non-empty child argv after '--'")
    args.command = args.command[1:]
    if any("\x00" in argument for argument in args.command):
        parser.error("child argv may not contain NUL")
    if args.command[0] != "cargo":
        parser.error("child executable must be exactly 'cargo'")
    if not BROKER.is_file():
        parser.error(f"broker not found: {BROKER}")
    if args.log:
        try:
            args.log_path = validated_log_path(args.log)
        except ValueError as exc:
            parser.error(str(exc))
    else:
        args.log_path = None
    return args


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    measurement_id = uuid.uuid4().hex

    lines = [
        "role: diagnostic_fallback",
        "acceptance_eligible: false",
        "release_proof: false",
        "timing_metric: broker_invocation_wall_time",
        f"label: {args.label}",
        f"date: {time.strftime('%Y-%m-%d %H:%M:%S %z')}",
        f"platform: {platform_descriptor()}",
        f"python: {platform.python_version()}",
        f"rustc: {safe_probe(['rustc', '-Vv'])}",
        f"cargo: {safe_probe(['cargo', '-V'])}",
        f"git: {safe_probe(['git', 'rev-parse', 'HEAD'])}",
        f"scope_prefix: {args.scope}",
        f"measurement_id: {measurement_id}",
        f"execution_class: {args.execution_class}",
        f"timeout_secs: {args.timeout_secs}",
        f"repeat: {args.repeat}",
        "",
    ]

    overall_exit = 0
    for index in range(args.repeat):
        # Scope identifies a sample only; the broker may still reuse a flight.
        suffix = f"-{measurement_id}-s{index + 1:03d}"
        scope = f"{args.scope[:64 - len(suffix)]}{suffix}"
        invocation = broker_argv(
            scope=scope,
            execution_class=args.execution_class,
            timeout_seconds=args.timeout_secs,
            command=args.command,
        )
        exit_code, elapsed = run_timed(invocation)
        broker_status = "zero_exit" if exit_code == 0 else "nonzero_exit"
        lines.append(
            f"run[{index}] scope={scope} exit={exit_code} "
            f"broker_status={broker_status} broker_elapsed_sec={elapsed:.2f} "
            "child_execution=unverified flight_reuse=unverified"
        )
        if exit_code != 0:
            overall_exit = exit_code
            break

    output = "\n".join(lines) + "\n"
    if args.log_path is not None:
        try:
            write_log(args.log_path, output)
        except Exception as exc:
            print(
                f"measure_build_log_write_failed: {type(exc).__name__}: {exc}",
                file=sys.stderr,
            )
            if overall_exit == 0:
                return LOG_WRITE_FAILURE_EXIT
    else:
        print(output, end="")
    return overall_exit


if __name__ == "__main__":
    raise SystemExit(main())
