#!/usr/bin/env python3
"""Regression guards for canonical host bootstrap entrypoints."""

from __future__ import annotations

import ast
import contextlib
import io
import json
import os
import runpy
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest import mock
from pathlib import Path, PureWindowsPath


REPO_ROOT = Path(__file__).resolve().parents[2]
UNIX_SETUPS = (
    REPO_ROOT / "scripts" / "setup_linux.sh",
    REPO_ROOT / "scripts" / "setup_macos.sh",
)
AUTHORITY_NAMES = (
    "KAGIROI_REMOTE_OPS_TOKEN",
    "KAGIROI_REMOTE_OPS_FIXED_TOKEN",
    "KAGIROI_REMOTE_OPS_TOKEN_FILE",
    "KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT",
    "KAGIROI_REMOTE_OPS_AUTHORITY_FD",
    "KAGIROI_REMOTE_OPS_AUTHORITY_ID",
    "RUSTUP_TOOLCHAIN",
)


def finished(stdout: str = "", returncode: int = 0) -> subprocess.CompletedProcess:
    return subprocess.CompletedProcess((), returncode, stdout)


# What "rustup component list --installed" prints when nothing is missing.
INSTALLED = """cargo-host
clippy-host
llvm-tools-host
rust-src
rust-std-aarch64-unknown-none
rust-std-host
rust-std-x86_64-unknown-linux-gnu
rust-std-x86_64-unknown-none
rustc-host
rustfmt-host
"""


def advice(result: subprocess.CompletedProcess) -> list[str]:
    """The commands that end the output of a check that failed."""
    return [line.strip() for line in result.stderr.partition("\n\n")[2].splitlines()]


def executable(path: Path, content: str) -> None:
    path.write_text(content, encoding="utf-8")
    path.chmod(0o700)


def run_installer_failure(script: Path, *, curl_fails: bool) -> tuple[int, list[Path]]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        home = root / "home"
        temp = root / "tmp"
        fake_bin = root / "bin"
        home.mkdir()
        temp.mkdir()
        fake_bin.mkdir()

        if curl_fails:
            executable(fake_bin / "curl", "#!/bin/bash\nexit 41\n")
        else:
            executable(
                fake_bin / "curl",
                """#!/bin/bash
while (($#)); do
  if [[ "$1" == "--output" ]]; then
    shift
    printf 'synthetic installer\n' >"$1"
  fi
  shift
done
""",
            )
        executable(fake_bin / "sh", "#!/bin/bash\nexit 42\n")

        env = {
            "HOME": str(home),
            "TMPDIR": str(temp),
            "PATH": f"{fake_bin}:/usr/bin:/bin",
            **{name: f"synthetic-{index}" for index, name in enumerate(AUTHORITY_NAMES)},
        }
        command = """
source "$1"
for name in \
  KAGIROI_REMOTE_OPS_TOKEN \
  KAGIROI_REMOTE_OPS_FIXED_TOKEN \
  KAGIROI_REMOTE_OPS_TOKEN_FILE \
  KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT \
  KAGIROI_REMOTE_OPS_AUTHORITY_FD \
  KAGIROI_REMOTE_OPS_AUTHORITY_ID \
  RUSTUP_TOOLCHAIN
do
  [[ -z "${!name+x}" ]] || exit 90
done
install_rustup
"""
        completed = subprocess.run(
            ["/bin/bash", "-c", command, "bootstrap-test", str(script)],
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        leftovers = list(temp.glob("kagiroi-rustup.*"))
        return completed.returncode, leftovers


class HostBootstrapContractTests(unittest.TestCase):
    def setUp(self) -> None:
        # dev.py refuses the tokens and wrappers a developer's shell may carry.
        kept = {name: os.environ[name] for name in ("PATH", "HOME", "TMPDIR") if name in os.environ}
        environment = mock.patch.dict(os.environ, kept, clear=True)
        environment.start()
        self.addCleanup(environment.stop)
        self.addCleanup(os.umask, os.umask(0o022))

    def test_tracked_inputs_are_visible_under_repository_ignore_rules(self) -> None:
        # Exclude personal Git settings from this repository-wide contract.
        conflicts = subprocess.check_output(
            ["git", "ls-files", "--cached", "--ignored", "--exclude-per-directory=.gitignore"],
            cwd=REPO_ROOT, text=True,
        )
        self.assertEqual(conflicts, "")

    def test_auto_crlf_keeps_pinned_inputs_and_package_examples_byte_exact(self) -> None:
        # Run the checkout filter on pinned blobs and on the example as it
        # appears in the working tree, even before a contributor stages it.
        paths = (
            "rust-toolchain.toml",
            "kxps.toml",
            "gen/orch_topology.toml",
            "apps/pkg/catalog.tsv",
            "libraryOS/common/src/dawn-us.xkb",
            "xtask/support/broker-entry.v1.json",
            "xtask/support/self_host/s1b.Cargo.lock",
            "xtask/support/self_host/s2a.Cargo.lock",
            "xtask/support/self_host/s2b.Cargo.lock",
            "xtask/support/self_host/s3.Cargo.lock",
            "xtask/support/self_host/s3_codegen_macro.json",
            "xtask/support/toolchains/qemu-virgl-metal-native-v19/patches/0008-cocoa-null-retire.patch",
            "apps/hello_world/vendor/s2n-bignum/bignum_add.S",
            "libraryOS/displayos/assets/fonts/Inter-LICENSE.txt",
            "libraryOS/displayos/assets/fonts/OFL.txt",
            "libraryOS/displayos/assets/ime/mozc/README.mozc",
            "libraryOS/displayos/assets/ime/words/nouns.tsv",
        )
        for path in paths:
            with self.subTest(path=path):
                blob = subprocess.check_output(["git", "cat-file", "blob", f":{path}"], cwd=REPO_ROOT)
                checkout = subprocess.check_output(
                    ["git", "-c", "core.autocrlf=true", "cat-file", "--filters", f"--path={path}", f":{path}"],
                    cwd=REPO_ROOT,
                )
                self.assertEqual(checkout, blob)

        with tempfile.TemporaryDirectory() as objects:
            env = {**os.environ, "GIT_OBJECT_DIRECTORY": objects}
            for name in ("greeting.txt", "hello.toml"):
                path = f"tools/kagiroi_pkg_tool/examples/{name}"
                with self.subTest(path=path):
                    blob = (REPO_ROOT / path).read_bytes()
                    self.assertIn(b"\n", blob)
                    self.assertNotIn(b"\r", blob)
                    oid = subprocess.check_output(
                        ["git", "hash-object", "-w", "--stdin"], cwd=REPO_ROOT, env=env, input=blob,
                    ).decode().strip()
                    checkout = subprocess.check_output(
                        ["git", "-c", "core.autocrlf=true", "cat-file", "--filters", f"--path={path}", oid],
                        cwd=REPO_ROOT, env=env,
                    )
                    self.assertEqual(checkout, blob)

    def test_cargo_configurations_parse_and_use_portable_linker_paths(self) -> None:
        configs = subprocess.check_output(
            ["git", "ls-files", "--", ".cargo/config.toml", "*/.cargo/config.toml"],
            cwd=REPO_ROOT, text=True,
        ).splitlines()
        self.assertIn(".cargo/config.toml", configs)
        for config in configs:
            with self.subTest(config=config):
                with (REPO_ROOT / config).open("rb") as stream:
                    targets = tomllib.load(stream).get("target", {})
                for target in targets.values():
                    for flag in target.get("rustflags", []):
                        if flag.startswith("link-arg=-T") and flag.endswith(".ld"):
                            script = flag.removeprefix("link-arg=-T")
                            self.assertFalse(Path(script).is_absolute(), flag)
                            self.assertFalse(PureWindowsPath(script).drive, flag)

    def test_unix_guidance_restores_rustup_in_the_callers_shell(self) -> None:
        for script in UNIX_SETUPS:
            with self.subTest(script=script.name), tempfile.TemporaryDirectory() as root:
                home = Path(root) / "test home"
                cargo = home / ".cargo"
                cargo.mkdir(parents=True)
                (cargo / "env").write_text('export PATH="$HOME/.cargo/bin:$PATH"\n', encoding="utf-8")
                env = {"HOME": str(home), "PATH": "/usr/bin:/bin"}
                guidance = subprocess.check_output(
                    ["/bin/bash", "-c", 'source "$1"; print_canonical_next_steps', "setup", str(script)],
                    env=env,
                    text=True,
                )
                steps = [line.strip() for line in guidance.splitlines() if line.startswith("  ")]
                self.assertEqual(steps, [
                    'if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi',
                    "python3 dev.py setup",
                    "python3 dev.py example",
                ])
                self.assertIn("python3 dev.py pkg", guidance)
                for installed in (True, False):
                    if not installed:
                        (cargo / "env").unlink()
                    observed = subprocess.check_output(
                        ["/bin/bash", "-euc", steps[0] + '\nprintf %s "$PATH"'], env=env, text=True
                    )
                    self.assertEqual(observed, (str(cargo / "bin") + ":" if installed else "") + env["PATH"])

    def test_mac_setup_uses_the_native_boot_toolchain(self) -> None:
        # Exercise main with a temporary checkout, never touch the host's brew or rustup.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/setup_macos.sh"
            script.parent.mkdir()
            shutil.copy2(UNIX_SETUPS[1], script)
            (root / "Cargo.toml").touch()
            (root / "scripts/kagiroi_broker_install.py").touch()
            command = """
source "$1"
uname() { echo Darwin; }
install_rustup() { :; }
rustup() { :; }
cargo() { [[ "$1" == --version ]]; }
brew() {
  echo "brew $*" >&2
  case "$1" in
    --prefix) echo "$HOME" ;;
    list) return 1 ;;
    install) return 0 ;;
    *) return 2 ;;
  esac
}
qemu-system-aarch64() { echo "aarch64 $*"; }
qemu-system-x86_64() { echo "x86 $*"; }
main "${@:2}"
"""
            result = subprocess.run(
                ["/bin/bash", "-c", command, "setup", str(script)],
                env={"HOME": directory, "PATH": "/usr/bin:/bin"}, text=True, capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("brew install qemu", result.stderr)
            self.assertNotIn("brew tap", result.stderr)
            self.assertNotIn("x86_64-unknown-linux-gnu", result.stderr)
            self.assertIn("aarch64 --version", result.stdout)

            host = subprocess.run(
                ["/bin/bash", "-c", command, "setup", str(script), "--host-only"],
                env={"HOME": directory, "PATH": "/usr/bin:/bin"}, text=True, capture_output=True, check=True,
            )
            self.assertIn("brew install python", host.stderr)
            self.assertNotIn("qemu", host.stderr)
            self.assertNotIn("aarch64 --version", host.stdout)

    def test_rootfs_missing_bsdtar_stops_before_fetch_or_stage_changes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            result = subprocess.run(
                [sys.executable, "-I", "-S", "-B", "scripts/build_compat_rootfs.py",
                 "--cache", str(root / "cache"), "--stage", str(root / "stage")],
                cwd=REPO_ROOT, env={"PATH": tmp, "HOME": tmp}, text=True, capture_output=True,
            )
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn("bsdtar", result.stderr)
            self.assertEqual(list(root.iterdir()), [])

    def test_developer_entry_stops_on_failure_and_preserves_arguments(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with mock.patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(78, "step")) as call:
            with mock.patch.object(sys, "argv", ["dev.py", "test"]):
                with self.assertRaises(subprocess.CalledProcessError) as failure:
                    entry["main"]()
            self.assertEqual(failure.exception.returncode, 78)
            self.assertEqual(call.call_count, 1)
            self.assertTrue(call.call_args.kwargs["check"])
            self.assertEqual(call.call_args.kwargs["cwd"], REPO_ROOT)
        args = ["check", "--base", "branch-name"]
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(subprocess, "run") as call, \
                mock.patch.object(sys, "argv", ["dev.py", *args]), mock.patch.object(sys, "platform", "darwin"), \
                mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)):
            # The two inputs of a check that a clone does not bring.
            for missing in (".git/kagiroi/host-admission.json", "dist/compat/rootfs.cpio"):
                with self.assertRaisesRegex(SystemExit, missing) as refused:
                    entry["main"]()
                self.assertIn("python3 dev.py", str(refused.exception))
                call.assert_not_called()
                (Path(tmp) / missing).parent.mkdir(parents=True)
                (Path(tmp) / missing).touch()
            entry["main"]()
        self.assertEqual(call.call_args.args[0], (*entry["PYTHON"], entry["CYCLE"], *args))

    def test_developer_entry_names_refused_variables_before_building(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        refused = {"GH_TOKEN": "fixture-value", "SOME_API_KEY": "fixture-value", "RUSTC_WRAPPER": "fixture-value"}
        for args in (["setup"], ["example"], ["pkg"], ["web"], ["demo"], ["check", "--base", "a branch"], ["run"],
                     ["desktop", "--prepare-only"]):
            with self.subTest(args=args), mock.patch.dict(os.environ, refused), \
                    mock.patch.object(sys, "argv", ["dev.py", *args]), mock.patch.object(sys, "platform", "darwin"), \
                    mock.patch.object(sys, "orig_argv", ["/long/path/Python", "dev.py", *args]), \
                    mock.patch.object(subprocess, "run") as run, self.assertRaises(SystemExit) as stopped:
                entry["main"]()
            run.assert_not_called()
            message = str(stopped.exception)
            self.assertNotIn("fixture-value", message)
            self.assertEqual(shlex.split(message.splitlines()[-1]), [
                "env", "-u", "GH_TOKEN", "-u", "SOME_API_KEY", "-u", "RUSTC_WRAPPER", "python3", "dev.py", *args])
        # Reading the help and the diagnosis, and the first test, need no broker.
        for args in ([], ["doctor"], ["check", "--help"]):
            with self.subTest(args=args), mock.patch.dict(os.environ, refused), \
                    mock.patch.object(sys, "platform", "darwin"), \
                    mock.patch.object(sys, "argv", ["dev.py", *args]), \
                    mock.patch.object(subprocess, "run", return_value=finished("git version 2.50.0\nRan 1 test in 0s")) as run, \
                    contextlib.redirect_stdout(io.StringIO()):
                entry["main"]()
            run.assert_called()

    def test_developer_entry_takes_back_the_group_write_bit_of_a_checkout_made_under_umask_002(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)):
            root = Path(tmp)
            (root / "xtask/support").mkdir(parents=True)
            policy, tool, untracked = (root / name for name in (
                "xtask/support/broker-policy.v1.json", "tool.sh", "untracked"))
            for path in (policy, tool, untracked):
                path.touch()
            (root / "link").symlink_to("untracked")
            subprocess.run(["git", "init", "-q", tmp], check=True)
            subprocess.run(["git", "-C", tmp, "add", "xtask", "tool.sh", "link"], check=True)
            for path, mode in ((policy, 0o664), (tool, 0o775), (untracked, 0o664), (policy.parent, 0o775)):
                path.chmod(mode)
            shown = io.StringIO()
            with contextlib.redirect_stdout(shown):
                entry["protect_checkout"]()
                entry["protect_checkout"]()
            self.assertEqual(len(shown.getvalue().splitlines()), 1)
            self.assertEqual([path.stat().st_mode & 0o777 for path in (policy, tool, untracked, policy.parent)],
                             [0o644, 0o755, 0o664, 0o755])
            # tar makes the folders of the source archive under the umask, too.
            root.chmod(0o775)
            policy.parent.chmod(0o775)
            with contextlib.redirect_stdout(shown):
                entry["protect_checkout"]()
            self.assertEqual([path.stat().st_mode & 0o777 for path in (root, policy.parent)], [0o755, 0o755])

    def test_developer_entry_keeps_details_in_a_log_and_shows_them_on_failure(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))

        def example(result, platform="darwin"):
            out, err = io.StringIO(), io.StringIO()
            with mock.patch.object(sys, "argv", ["dev.py", "example"]), \
                    mock.patch.object(sys, "platform", platform), \
                    mock.patch.object(shutil, "which", return_value="cargo"), \
                    mock.patch.object(subprocess, "run", return_value=result), \
                    contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                try:
                    entry["main"]()
                    code = 0
                except subprocess.CalledProcessError as error:
                    code = error.returncode
            return code, out.getvalue(), err.getvalue()

        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)):
            broker = Path(tmp) / entry["BROKER"]
            broker.parent.mkdir(parents=True)
            broker.touch()
            log = Path(tmp) / "out/dev/pkg-example.log"
            restored = "test example_packs_a_text_file_and_restores_it_after_removal ... ok"
            # The log can go into an issue, so it does not name the folder.
            details = f"test another ... ok\n{restored}\ntest result: ok. 2 passed\nevidence=out/run/a.json\n"
            raw = details.replace("evidence=", f"evidence={tmp}/")
            code, out, _ = example(finished(raw))
            self.assertEqual((code, len(out.splitlines()), log.read_text()), (0, 2, details))
            self.assertEqual(out.splitlines()[0], restored)
            self.assertIn("out/dev/pkg-example.log", out)
            self.assertNotIn("前回", out)
            # The broker answers an unchanged test with a record that names the run it took the result from.
            record = Path(tmp) / "out/run/b.json"
            record.parent.mkdir()
            adopted = json.dumps({"adopted_owner_terminal": {"required": True, "path": f"{tmp}/out/run/a.json"}})
            record.write_text(adopted)
            again = "evidence=out/run/b.json\n"
            code, out, _ = example(finished(f"evidence={tmp}/out/run/b.json\n"))
            self.assertEqual((code, out.splitlines()[0], log.read_text()), (0, restored, details))
            self.assertIn("前回の合格結果", out)
            # A fresh build can also print only an evidence path. Never keep an unrelated log.
            record.write_text(json.dumps({"adopted_owner_terminal": {"required": False, "path": "", "digest": ""}}))
            code, out, _ = example(finished(again))
            self.assertEqual((code, log.read_text()), (0, again))
            self.assertNotIn("前回", out)
            self.assertNotIn(restored, out)
            # A prefix of another run's path is not the path of the adopted run.
            log.write_text(details)
            record.write_text(json.dumps({"adopted_owner_terminal": {"required": True, "path": "out/run/a"}}))
            code, out, _ = example(finished(again))
            self.assertEqual((code, log.read_text()), (0, again))
            self.assertNotIn(restored, out)
            code, out, err = example(finished("test result: FAILED\n", 101))
            self.assertEqual((code, out, log.read_text()), (101, "test result: FAILED\n", "test result: FAILED\n"))
            self.assertIn("out/dev/pkg-example.log", err)
            self.assertNotIn("dev.py setup", err)
            # After a run of other sources, its output is not shown as that of the earlier result.
            record.write_text(adopted)
            code, out, _ = example(finished(again))
            self.assertEqual((code, len(out.splitlines()), log.read_text()), (0, 1, again))
            code, _, err = example(finished('{"blocking_reason":"broker_entry_source_stale"}\n', 78))
            self.assertEqual(code, 78)
            self.assertIn("python3 dev.py setup", err)
            refused = finished('{"blocking_reason":"host_admission_rejected","child_started":false}\n', 78)
            self.assertIn("python3 dev.py doctor", example(refused)[2])
            # The diagnosis is for macOS only, so another host is not sent to it.
            _, out, err = example(refused, "linux")
            self.assertIn("host_admission_rejected", out)
            self.assertIn("「kagiroi-broker:」", err)
            self.assertNotIn("doctor", err)

    def test_the_reason_of_the_broker_is_the_last_thing_shown(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        waiting = "kagiroi-broker: waiting for another run"
        why, following = "kagiroi-broker: source_changed: a file changed", "kagiroi-broker: next: run it again"
        for reason in ([waiting, why, following], [waiting]):
            script = "import sys; print('details'); print({!r}, file=sys.stderr); sys.exit(78)".format("\n".join(reason))
            with self.subTest(reason=reason), tempfile.TemporaryDirectory() as tmp, \
                    mock.patch.dict(entry["logged"].__globals__, ROOT=Path(tmp)), \
                    contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(subprocess.CalledProcessError) as failure:
                    entry["logged"]("example", (sys.executable, "-c", script))
                self.assertEqual((failure.exception.returncode, out.getvalue()), (78, "details\n"))
                # What the run writes appears while it runs, and the reason once more at the end.
                shown = err.getvalue().splitlines()
                again = reason[1:]
                self.assertEqual(shown[:len(reason)], reason)
                self.assertIn("out/dev/example.log", shown[-1 - len(again)])
                self.assertEqual(shown[len(shown) - len(again):], again)
                self.assertEqual((Path(tmp) / "out/dev/example.log").read_text().splitlines(), ["details", *again])

    def test_a_run_ends_even_when_nobody_reads_its_progress(self) -> None:
        class Closed(io.StringIO):
            def write(self, text):
                raise BrokenPipeError

        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        script = "import sys; sys.stderr.write('x' * 1000000); print('done')"
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(entry["logged"].__globals__, ROOT=Path(tmp)), \
                contextlib.redirect_stderr(Closed()):
            entry["logged"]("example", (sys.executable, "-c", script), timeout=60)
            self.assertEqual((Path(tmp) / "out/dev/example.log").read_text(), "done\n")

    def test_a_run_started_from_a_terminal_still_writes_to_a_terminal(self) -> None:
        import pty  # Not on Windows, where the module does not import.
        script = ("import runpy, sys; from pathlib import Path; entry = runpy.run_path('dev.py'); "
                  "entry['logged'].__globals__['ROOT'] = Path(sys.argv[1]); "
                  "child = 'import os, sys; print(os.get_terminal_size(2).columns > 0, \\'\\\\x1b[K\u3042\\', file=sys.stderr)'; "
                  "entry['logged']('example', (sys.executable, '-c', child))")
        with tempfile.TemporaryDirectory() as tmp:
            controller, terminal = pty.openpty()
            try:
                import termios
                termios.tcsetwinsize(terminal, (24, 80))
                subprocess.run([sys.executable, "-c", script, tmp], cwd=REPO_ROOT, check=True, stderr=terminal,
                               stdin=subprocess.DEVNULL, timeout=60)
                self.assertEqual(os.read(controller, 1024).decode(), "True \x1b[K\u3042\r\n")
            finally:
                os.close(terminal)
                os.close(controller)

    def test_demo_builds_first_and_serves_its_own_folder_without_the_broker(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp, socket.create_server(("127.0.0.1", 0)) as taken, \
                mock.patch.dict(entry["demo"].__globals__, ROOT=Path(tmp), DEMO_PORT=taken.getsockname()[1]), \
                mock.patch.object(shutil, "which", return_value="cargo"), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            broker = Path(tmp) / entry["BROKER"]
            broker.parent.mkdir(parents=True)
            broker.touch()
            leftover = Path(tmp) / "out/dev/demo-1"
            leftover.mkdir(parents=True)
            commands, pages = [], []

            def run(command, **_):
                commands.append(command)
                if command[0] == "rustup":
                    return finished(targets)
                site = Path(tmp) / command[-1]
                self.assertEqual(command[-2:], ("--out-dir", str(site.relative_to(tmp))))
                self.assertEqual(list(site.parent.parent.glob("demo-*")), [site.parent])
                site.mkdir()
                (site / "index.html").write_text("the demo")
                return finished()

            def serve(server):
                with socket.create_connection(server.server_address) as client:
                    client.sendall(b"GET / HTTP/1.0\r\n\r\n")
                    server.handle_request()
                    pages.append(b"".join(iter(lambda: client.recv(4096), b"")))
                raise KeyboardInterrupt

            with mock.patch.object(subprocess, "run", side_effect=run), \
                    mock.patch.object(entry["http"].server.ThreadingHTTPServer, "serve_forever", serve):
                targets = "aarch64-unknown-none\n"
                with self.assertRaisesRegex(SystemExit, "rustup target add wasm32-unknown-unknown"):
                    entry["demo"]()
                targets = "wasm32-unknown-unknown\n"
                with self.assertRaisesRegex(SystemExit, "Another program uses"):
                    entry["demo"]()
                self.assertEqual({command[0] for command in commands}, {"rustup"})
                taken.close()
                with self.assertRaises(KeyboardInterrupt):
                    entry["demo"]()
            self.assertEqual(commands[-1][:-2], (
                entry["BROKER"], "--scope", "policy-demo", "--execution-class", "authority-free-local-diagnostic",
                "--timeout-secs", "1200", "--", "cargo", "run", "--locked", "--package", "xtask", "--",
                "wasm-web-demo", "--release"))
            self.assertTrue(pages[0].endswith(b"the demo"), pages)
            self.assertEqual(list(leftover.parent.glob("demo-*")), [])

    def test_an_old_python_is_told_how_to_get_a_newer_one(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        for host, found, last in (("darwin", "python3.12", "  python3.12 dev.py pkg"), ("darwin", None, "  brew install python"),
                                  ("linux", None, "  sudo apt-get install python3.11")):
            with self.subTest(host=host, found=found), mock.patch.object(sys, "version_info", (3, 9, 6)), \
                    mock.patch.object(sys, "platform", host), mock.patch.object(sys, "argv", ["dev.py", "pkg"]), \
                    mock.patch.object(shutil, "which", side_effect=lambda name: name if name == found else None), \
                    self.assertRaises(SystemExit) as stopped:
                entry["main"]()
            message = str(stopped.exception).splitlines()
            self.assertIn("今の Python は 3.9.6", message[0])
            self.assertIn("This is Python 3.9.6", message[1])
            self.assertEqual(message[2:], [last])
        # It has to read the file before it can say so.
        ast.parse((REPO_ROOT / "dev.py").read_text(encoding="utf-8"), feature_version=(3, 9))

    def test_first_test_explains_its_counts_and_a_failure(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        results = [finished("...\nRan 13 tests in 0.1s\n\nOK\nidentity gate ok: track=x\n"),
                   finished("...\nRan 18 tests in 0.5s\n\nOK (skipped=1)\n")]
        with mock.patch.object(subprocess, "run", side_effect=results), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            entry["first_test"]()
        self.assertEqual(len(out.getvalue().splitlines()), 3)
        self.assertIn("13件を実行\n", out.getvalue())
        self.assertIn("18件を実行（うち1件は", out.getvalue())
        self.assertIn("初回テストに合格しました", out.getvalue())
        self.assertNotIn("track=", out.getvalue())
        with mock.patch.object(subprocess, "run", return_value=finished("FAIL: test_x\n", 1)), \
                contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()) as err, \
                self.assertRaises(subprocess.CalledProcessError):
            entry["first_test"]()
        self.assertEqual(out.getvalue(), "FAIL: test_x\n")
        self.assertIn("The first test failed", err.getvalue())

    def test_a_terminal_without_cargo_is_told_how_to_find_it_before_building(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)), \
                mock.patch.object(shutil, "which", side_effect=lambda name: None if name == "cargo" else name), \
                mock.patch.object(subprocess, "run") as run:
            broker = Path(tmp) / entry["BROKER"]
            broker.parent.mkdir(parents=True)
            broker.touch()
            run.return_value.stdout = "v22.13.0\n"
            for action, before in (("example", []), ("pkg", []), ("demo", []), ("web", [("node", "--version")])):
                run.reset_mock()
                with self.subTest(action=action), mock.patch.object(sys, "argv", ["dev.py", action]), \
                        self.assertRaisesRegex(SystemExit, r"\. \"\$HOME/\.cargo/env\""):
                    entry["main"]()
                self.assertEqual([call.args[0] for call in run.call_args_list], before)

    def test_setup_verifies_an_archive_before_building_and_preserves_existing_git(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        python = entry["PYTHON"]
        commands = [
            ("bash", "scripts/cargo_check.sh", "--check-only"),
            (*python, "scripts/kagiroi_broker_install.py"),
            (entry["BROKER"], "--check-instructions"),
        ]
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.dict(entry["setup"].__globals__, ROOT=Path(tmp)), \
                mock.patch.object(os, "access", return_value=True), \
                contextlib.redirect_stdout(io.StringIO()) as shown, \
                mock.patch.object(subprocess, "run", return_value=finished("detail\n")) as run:
            # "Download ZIP" on GitHub brings neither of the two.
            with self.assertRaisesRegex(SystemExit, "Download ZIP") as refused:
                entry["setup"]()
            self.assertIn("\n  git clone https://github.com/converghub/Kagiroi.git\n", str(refused.exception))
            run.assert_not_called()
            (Path(tmp) / "SOURCE_DISTRIBUTION.json").touch()
            entry["setup"]()
            self.assertEqual([call.args[0] for call in run.call_args_list], [
                (*python, "scripts/public_source/checkout.py", "--init-git"), *commands,
            ])
            run.reset_mock()
            (Path(tmp) / ".git").mkdir()
            entry["setup"]()
            self.assertEqual([call.args[0] for call in run.call_args_list], commands)
            self.assertNotIn("detail", shown.getvalue())
            self.assertEqual((Path(tmp) / "out/dev/setup.log").read_text(), "detail\n" * 3)
            run.reset_mock()
            entry["setup"](dev_cycle=True)
            self.assertEqual([call.args[0] for call in run.call_args_list],
                             [*commands, (*python, entry["CYCLE"], "host-setup")])
            # What is missing in Rust ends the output, and nothing is built.
            run.reset_mock()
            run.return_value = subprocess.CompletedProcess((), 1, "detail\n", "advice\n  python3 dev.py setup\n")
            with self.assertRaises(SystemExit) as refused, contextlib.redirect_stderr(io.StringIO()) as err:
                entry["setup"]()
            self.assertIn("out/dev/setup.log", err.getvalue())
            self.assertEqual(str(refused.exception), "advice\n  python3 dev.py setup")
            self.assertEqual([call.args[0] for call in run.call_args_list], commands[:1])
            self.assertEqual((Path(tmp) / "out/dev/setup.log").read_text(), "detail\nadvice\n  python3 dev.py setup\n")

    def test_only_setup_with_its_one_option_takes_arguments(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        for args, hint in ((["setup", "--devcycle"], "--dev-cycle"), (["pkg", "--all"], "takes no options")):
            with self.subTest(args=args), mock.patch.object(sys, "argv", ["dev.py", *args]), \
                    mock.patch.object(subprocess, "run") as run, \
                    mock.patch("argparse.ArgumentParser.error", side_effect=SystemExit) as error, \
                    self.assertRaises(SystemExit):
                entry["main"]()
            self.assertIn(hint, error.call_args.args[0])
            run.assert_not_called()

    def test_setup_explains_missing_system_tools_before_building(self):
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        for system, hint in (("darwin", "xcode-select"), ("linux", "procps")):
            with self.subTest(system=system), mock.patch.object(sys, "platform", system), \
                    mock.patch.object(os, "access", return_value=False), \
                    mock.patch.object(os.path, "lexists", return_value=True), \
                    mock.patch.object(subprocess, "run") as run:
                with self.assertRaisesRegex(SystemExit, hint):
                    entry["setup"]()
                run.assert_not_called()

    def test_package_entry_uses_broker_and_includes_both_packages_and_ignored_tests(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(sys, "argv", ["dev.py", "pkg"]), \
                mock.patch.object(shutil, "which", return_value="cargo"), \
                mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)), \
                mock.patch.object(Path, "is_file", return_value=True), \
                contextlib.redirect_stdout(io.StringIO()), \
                mock.patch.object(subprocess, "run", return_value=finished()) as run:
            entry["main"]()
        run.assert_called_once()
        self.assertEqual(run.call_args.args[0], (
            entry["BROKER"], "--scope", "pkg-host", "--execution-class",
            "authority-free-local-diagnostic", "--timeout-secs", "1200", "--", "cargo",
            "test", "--locked", "--package", "kagiroi_pkg_format", "--package",
            "kagiroi_pkg_tool", "--no-fail-fast", "--", "--include-ignored",
        ))
        self.assertEqual(run.call_args.kwargs["cwd"], Path(tmp))

    def test_example_uses_the_existing_cli_tests(self):
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(sys, "argv", ["dev.py", "example"]), \
                mock.patch.object(shutil, "which", return_value="cargo"), \
                mock.patch.dict(entry["main"].__globals__, ROOT=Path(tmp)), \
                mock.patch.object(Path, "is_file", return_value=True), \
                contextlib.redirect_stdout(io.StringIO()), \
                mock.patch.object(subprocess, "run", return_value=finished()) as run:
            entry["main"]()
        command = run.call_args.args[0]
        self.assertEqual(command[0], entry["BROKER"])
        self.assertEqual(command[command.index("--") + 1:],
                         ("cargo", "test", "--locked", "--package", "kagiroi_pkg_tool", "--test", "cli"))

    def test_old_or_unrecognized_versions_stop_before_the_first_build(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        for action, tool, version in (
            ("test", "git", "git version 2.27.1"),
            ("setup", "git", "git version 2.9.0"),
            ("web", "node", "v22.12.1"),
            ("web", "node", "unknown"),
        ):
            with self.subTest(version=version), mock.patch.object(sys, "argv", ["dev.py", action]), \
                    mock.patch.object(shutil, "which", return_value=tool), \
                    mock.patch.object(subprocess, "run") as run:
                run.return_value.stdout = version
                with self.assertRaisesRegex(SystemExit, tool):
                    entry["main"]()
                self.assertEqual([call.args[0] for call in run.call_args_list], [(tool, "--version")])

    def test_cargo_runner_commands_explain_unsupported_hosts_and_paths_before_building(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        for args in (["doctor"], ["check"], ["run"], ["demo"], ["desktop"], ["desktop", "--prepare-only"], ["setup", "--dev-cycle"]):
            # The demo only needs Cargo, so it runs on Linux, too.
            linux = ("/some work/kagiroi", "空白") if args == ["demo"] else ("/work/kagiroi", "macOS")
            for host, path, message in (("darwin", "/some work/kagiroi", "空白"), ("linux", *linux)):
                with self.subTest(args=args, host=host), mock.patch.object(sys, "argv", ["dev.py", *args]), \
                        mock.patch.object(sys, "platform", host), \
                        mock.patch.dict(entry["main"].__globals__, ROOT=Path(path)), \
                        mock.patch.object(subprocess, "run") as run, \
                        mock.patch("argparse.ArgumentParser.error", side_effect=SystemExit) as error:
                    with self.assertRaises(SystemExit):
                        entry["main"]()
                    self.assertIn(message, error.call_args.args[0])
                    run.assert_not_called()
        with mock.patch.object(sys, "argv", ["dev.py", "desktop", "--help"]), \
                mock.patch.object(sys, "platform", "linux"), mock.patch.object(subprocess, "run") as run:
            entry["main"]()
            self.assertEqual(run.call_args.args[0][-2:], ("desktop", "--help"))

    def test_web_uses_its_own_build_and_every_test_file(self) -> None:
        entry = runpy.run_path(str(REPO_ROOT / "dev.py"))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "test project"
            tests = root / "web/dawn-wasm/tests"
            tests.mkdir(parents=True)
            for name in ("b.test.mjs", "a.test.mjs", "not-a-test.mjs"):
                (tests / name).touch()
            wasm = root / "out/cargo/wasm32-unknown-unknown/release/displayos.wasm"
            wasm.parent.mkdir(parents=True)
            wasm.touch()
            broker = root / entry["BROKER"]
            broker.parent.mkdir(parents=True)
            broker.touch()
            with mock.patch.dict(entry["web"].__globals__, ROOT=root), \
                    mock.patch.object(shutil, "which", return_value="node"), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    mock.patch.object(subprocess, "run") as run:
                version = mock.Mock(stdout="v22.13.0\n")
                run.side_effect = [version, mock.Mock(stdout="wasm32-unknown-unknown\n"), finished(), finished()]
                entry["web"]()
                build, test = run.call_args_list[-2:]
                self.assertEqual(build.args[0][0], entry["BROKER"])
                self.assertIn("authority-free-local-diagnostic", build.args[0])
                self.assertIn("--locked", build.args[0])
                self.assertEqual(test.args[0], ("node", "--test", tests / "a.test.mjs", tests / "b.test.mjs"))
                self.assertEqual(test.kwargs["env"]["KAGIROI_DAWN_PQC_WASM"], str(wasm))
                run.reset_mock()
                run.side_effect = [version, mock.Mock(stdout="aarch64-unknown-none\n")]
                with self.assertRaisesRegex(SystemExit, "rustup target add"):
                    entry["web"]()
                self.assertEqual([call.args[0] for call in run.call_args_list], [
                    ("node", "--version"), ("rustup", "target", "list", "--installed"),
                ])

    def test_linux_package_plan_includes_rootfs_tools(self) -> None:
        # Simulate the *resolved* name (dnf may be a symlink). Never run sudo.
        command = """
source "$1"
resolved=$2
candidate_name=$3
trusted_system_executable() {
    case "$1" in
        env) echo /usr/bin/env ;;
        "$candidate_name") echo "/usr/bin/$resolved" ;;
        *) return 1 ;;
    esac
}
as_root() { printf '%s\\n' "$*"; }
install_host_packages "${@:4}"
"""
        for manager, python, archive in (
            ("apt-get", "python3", "libarchive-tools"),
            ("dnf", "python3", "bsdtar"),
            ("dnf-3", "python3", "bsdtar"),
            ("dnf5", "python3", "bsdtar"),
            ("pacman", "python", "libarchive"),
            ("yum", "python3", None),
            ("zypper", "python3", None),
        ):
            with self.subTest(manager=manager):
                result = subprocess.run(
                    ["/bin/bash", "-c", command, "setup", str(UNIX_SETUPS[0]),
                     manager, "dnf" if manager.startswith("dnf") else manager],
                    check=True, text=True, capture_output=True,
                )
                self.assertEqual(result.stderr, "")
                args = result.stdout.splitlines()[-1].split()
                for name in ("/usr/bin/" + manager, python, "cpio", "clang", "lld", archive):
                    if name:
                        self.assertIn(name, args)
                if manager == "apt-get":
                    self.assertIn("qemu-system-arm", args)
                    self.assertIn("qemu-system-gui", args)
                if manager.startswith("dnf") or manager == "pacman":
                    self.assertIn("qemu-system-aarch64", args)
                    self.assertIn("qemu-ui-sdl", args)
                if manager == "zypper":
                    self.assertIn("qemu-arm", args)
                host = subprocess.run(
                    [*result.args, "--host-only"], check=True, text=True, capture_output=True,
                ).stdout.splitlines()[-1].split()
                self.assertIn(python, host)
                self.assertIn("git", host)
                for plan in (args, host):
                    self.assertIn("procps" if manager in ("apt-get", "zypper") else "procps-ng", plan)
                self.assertFalse(any("qemu" in arg or "ovmf" in arg for arg in host))
        unexpected = subprocess.run(
            ["/bin/bash", "-c", command, "setup", str(UNIX_SETUPS[0]), "dnf-other", "dnf"],
            check=False, text=True, capture_output=True,
        )
        self.assertNotEqual(unexpected.returncode, 0)
        self.assertNotIn(" install ", unexpected.stdout)

    def test_linux_ci_installs_the_x86_boot_linker(self) -> None:
        # xtask defaults to clang -fuse-ld=lld when building the x86 boot image.
        workflow = REPO_ROOT / ".github" / "workflows" / "xtask-ci.yml"
        job = None
        checked = set()
        for line in workflow.read_text(encoding="utf-8").splitlines():
            if line.startswith("  ") and not line.startswith("   ") and line.endswith(":"):
                job = line.strip().removesuffix(":")
            args = line.partition("#")[0].split()
            if args[:3] == ["sudo", "apt-get", "install"] and "qemu-system-x86" in args:
                with self.subTest(job=job):
                    self.assertIn("clang", args)
                    self.assertIn("lld", args)
                checked.add(job)
        self.assertTrue({"ci", "blessed-lanes"} <= checked, checked)

    def test_cargo_guidance_only_recommends_a_build_after_success(self) -> None:
        script = REPO_ROOT / "scripts" / "cargo_check.sh"
        with tempfile.TemporaryDirectory() as root:
            fake_bin = Path(root)
            for program in ("cargo", "rustc"):
                executable(fake_bin / program, '#!/bin/bash\n[[ "$*" = --version ]]\n')
            for valid, override in ((True, False), (False, True), (False, False)):
                with self.subTest(valid=valid, override=override):
                    result = self.cargo_check(script, fake_bin, INSTALLED, valid, override)
                    self.assertEqual(result.returncode, 0 if valid else 1, result.stderr)
                    self.assertEqual("python3 dev.py setup" in result.stdout, valid)
                    self.assertEqual("python3 dev.py pkg" in result.stdout, valid)
                    self.assertEqual("python3 dev.py doctor" in result.stdout, valid)
                    self.assertNotIn("cargo run --package xtask -- run", result.stdout)
                    self.assertEqual(advice(result), [] if valid else [
                        "unset RUSTUP_TOOLCHAIN" if override else "rustup override unset", "python3 dev.py setup"])

    def test_cargo_guidance_ends_with_the_command_that_installs_what_is_missing(self) -> None:
        script = REPO_ROOT / "scripts" / "cargo_check.sh"
        pinned = tomllib.loads((REPO_ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]
        install = (f"rustup toolchain install {pinned['channel']} --profile minimal --component "
                   f"{','.join(pinned['components'])} --target {','.join(pinned['targets'])}")
        with tempfile.TemporaryDirectory() as root:
            fake_bin = Path(root)
            for program in ("cargo", "rustc"):
                executable(fake_bin / program, '#!/bin/bash\n[[ "$*" = --version ]]\n')
            for missing, installed in ((pinned["channel"], None),
                                       ("clippy", INSTALLED.replace("clippy-host\n", "")),
                                       ("llvm-tools-preview", INSTALLED.replace("llvm-tools-host\n", "")),
                                       ("rust-src", INSTALLED.replace("rust-src\n", "")),
                                       ("aarch64-unknown-none", INSTALLED.replace("rust-std-aarch64-unknown-none\n", ""))):
                for override in (False, True):
                    with self.subTest(missing=missing, override=override):
                        result = self.cargo_check(script, fake_bin, installed, not override, override)
                        self.assertEqual(result.returncode, 1)
                        self.assertIn(f"({missing})", result.stderr)
                        self.assertEqual(advice(result), [
                            *["unset RUSTUP_TOOLCHAIN"][:override], install, "python3 dev.py setup"])
            # The guides give the same command to people who skip the script for their system.
            for guide in ("README.md", "README.en.md"):
                self.assertIn(f"\n{install}\n", (REPO_ROOT / guide).read_text(encoding="utf-8"))
            environment = 'if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi'
            (fake_bin / "cargo").unlink()
            (fake_bin / "uname").symlink_to("/usr/bin/uname" if Path("/usr/bin/uname").exists() else "/bin/uname")
            system = "macos" if sys.platform == "darwin" else "linux"
            for home, before in ((False, [f"./scripts/setup_{system}.sh --host-only"]), (True, [])):
                if home:
                    (fake_bin / ".cargo").mkdir()
                    (fake_bin / ".cargo/env").touch()
                with self.subTest(home=home):
                    result = self.cargo_check(script, fake_bin, INSTALLED, True, False)
                    self.assertEqual(result.returncode, 1)
                    self.assertEqual(advice(result), [*before, environment, "python3 dev.py setup"])

    @staticmethod
    def cargo_check(script, fake_bin, installed, bound, override):
        """The check, with a rustup that has the named components and binds the version file or not."""
        (fake_bin / "installed").write_text(installed or "")
        selection = '"$PWD/rust-toolchain.toml"' if bound else "override"
        executable(fake_bin / "rustup", '#!/bin/bash\n[[ "$RUSTUP_AUTO_INSTALL" == 0 ]] || exit 99\n'
                   'if [[ "$1" == component ]]; then '
                   + ('cat "${0%/*}/installed"' if installed is not None else "exit 1")
                   + f"; else echo {selection}; fi\n")
        env = {"HOME": str(fake_bin), "PATH": f"{fake_bin}:/usr/bin:/bin"}
        if override:
            env["RUSTUP_TOOLCHAIN"] = "stable"
        return subprocess.run(["/bin/bash", str(script)], check=False, capture_output=True, text=True, env=env)

    def test_unix_installers_clean_up_after_a_failed_download_or_installer(self) -> None:
        for script in UNIX_SETUPS:
            for curl_fails in (True, False):
                with self.subTest(script=script.name, curl_fails=curl_fails):
                    status, leftovers = run_installer_failure(script, curl_fails=curl_fails)
                    # 90: an authority variable or RUSTUP_TOOLCHAIN survived the source.
                    self.assertNotIn(status, (0, 90))
                    self.assertEqual(leftovers, [])

    def test_unix_ovmf_symlinks_are_rejected_before_an_external_write(self) -> None:
        command = (
            'source "$1"; root=$(ensure_ovmf_destination_root); '
            'validate_ovmf_destinations "$root"'
        )
        for source in UNIX_SETUPS:
            for linked in ("root", "file"):
                with self.subTest(script=source.name, linked=linked), \
                        tempfile.TemporaryDirectory() as directory:
                    root = Path(directory).resolve()
                    repo = root / "repo"
                    external = root / "external"
                    (repo / "scripts").mkdir(parents=True)
                    external.mkdir()
                    copied = repo / "scripts" / source.name
                    shutil.copy2(source, copied)
                    victim = external / "OVMF_CODE.fd"
                    victim.write_text("preserve", encoding="utf-8")
                    if linked == "root":
                        (repo / "ovmf").symlink_to(external, target_is_directory=True)
                    else:
                        (repo / "ovmf").mkdir()
                        (repo / "ovmf" / victim.name).symlink_to(victim)
                    completed = subprocess.run(
                        ["/bin/bash", "-c", command, "bootstrap-test", str(copied)],
                        check=False,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                        env={"HOME": str(root / "home"), "PATH": "/usr/bin:/bin"},
                    )
                    self.assertNotEqual(completed.returncode, 0)
                    self.assertEqual(list(external.iterdir()), [victim])
                    self.assertEqual(victim.read_text(encoding="utf-8"), "preserve")

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux-only path contract")
    def test_linux_privileged_tool_resolution_ignores_hostile_path(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            fake_bin = Path(directory)
            executable(fake_bin / "env", "#!/bin/bash\nexit 99\n")
            completed = subprocess.run(
                [
                    "/bin/bash",
                    "-c",
                    'source "$1"; trusted_system_executable env',
                    "bootstrap-test",
                    str(REPO_ROOT / "scripts" / "setup_linux.sh"),
                ],
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                env={
                    "HOME": str(fake_bin),
                    "PATH": f"{fake_bin}:/usr/bin:/bin",
                },
            )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertIn(completed.stdout.strip(), {"/usr/bin/env", "/bin/env"})
        self.assertNotEqual(completed.stdout.strip(), str(fake_bin / "env"))

    def test_linux_accepts_the_rust_sudo_and_coreutils_of_new_ubuntu(self) -> None:
        # The two system tools it asks are replaced, so nothing of this host decides.
        command = """
source "$1"
target=$3 shared=$4
/usr/bin/readlink() { printf '%s\\n' "$target"; }
/usr/bin/stat() { if [[ "${@: -1}" == "$shared" ]]; then echo "0 775"; else echo "0 755"; fi; }
trusted_system_executable "$2"
"""
        script = str(REPO_ROOT / "scripts/setup_linux.sh")
        for name, resolved, writable, expected in (
            ("sudo", "/usr/bin/sudo", "", "/usr/bin/sudo"),
            ("sudo", "/usr/lib/cargo/bin/sudo", "", "/usr/lib/cargo/bin/sudo"),
            ("env", "/usr/lib/cargo/bin/coreutils/env", "", "/usr/lib/cargo/bin/coreutils/env"),
            # One program for many commands has to be called by the command's name.
            ("env", "/usr/bin/coreutils", "", "/usr/bin/env"),
            ("env", "/usr/lib/cargo/bin/coreutils/coreutils", "", "/usr/bin/env"),
            ("sudo", "/usr/lib/cargo/bin/sudo", "/usr/lib/cargo/bin/sudo", ""),
            ("sudo", "/usr/lib/cargo/bin/sudo", "/usr/lib/cargo", ""),
            ("sudo", "/usr/lib/cargo/bin/sudo", "/", ""),
            ("sudo", "/usr/lib/cargo/bin/other/sudo", "", ""),
            ("sudo", "/home/user/.cargo/bin/sudo", "", ""),
        ):
            with self.subTest(resolved=resolved, writable=writable):
                result = subprocess.run(["/bin/bash", "-c", command, "setup", script, name, resolved, writable],
                                        text=True, capture_output=True, check=False)
                self.assertEqual((result.stdout.strip(), result.returncode == 0), (expected, bool(expected)),
                                 result.stderr)

    def test_linux_names_the_toolchain_for_a_rustup_that_does_not_read_the_file(self) -> None:
        toolchain = tomllib.loads((REPO_ROOT / "rust-toolchain.toml").read_text())["toolchain"]
        with tempfile.TemporaryDirectory() as tmp:
            commands = Path(tmp)
            executable(commands / "rustup", '#!/bin/sh\necho "rustup $*"\n')
            executable(commands / "cargo", "#!/bin/sh\n")
            result = subprocess.run(
                ["/bin/bash", "-c", 'source "$1"; install_rustup', "setup",
                 str(REPO_ROOT / "scripts/setup_linux.sh")],
                env={"HOME": tmp, "PATH": f"{tmp}:/usr/bin:/bin"}, text=True, capture_output=True, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[-1], " ".join((
            "rustup toolchain install", toolchain["channel"], "--profile minimal", "--component", ",".join(toolchain["components"]),
            "--target", ",".join(toolchain["targets"]))))

    def test_linux_finds_a_python_that_can_run_dev_py(self) -> None:
        def python(version: str) -> str:
            old = tuple(map(int, version.split("."))) < (3, 11)
            return f"#!/bin/sh\nexit {int(old)}\n"

        for installed, expected in (({"python3": "3.12"}, "python3"),
                                    ({"python3": "3.10", "python3.11": "3.11"}, "python3.11"),
                                    ({"python3": "3.10"}, None)):
            with self.subTest(installed=installed), tempfile.TemporaryDirectory() as tmp:
                for name, version in installed.items():
                    executable(Path(tmp) / name, python(version))
                command = """
source "$1"
uname() { echo Linux; }
install_host_packages() { :; }
install_rustup() { :; }
PATH="$2"
main --host-only
"""
                result = subprocess.run(
                    ["/bin/bash", "-c", command, "setup", str(REPO_ROOT / "scripts/setup_linux.sh"), tmp],
                    text=True, capture_output=True, check=False)
                # `cat` is not on this PATH; the choice of Python is what counts.
                self.assertEqual("Python 3.11 以降が見つかりません" in result.stdout, expected is None, result.stdout)
                named = subprocess.run(
                    ["/bin/bash", "-c", 'source "$1"; print_canonical_next_steps $2', "setup",
                     str(REPO_ROOT / "scripts/setup_linux.sh"), expected or ""],
                    text=True, capture_output=True, check=True).stdout
                self.assertIn(f"\n  {expected or 'python3'} dev.py setup\n", named)

    def test_windows_bootstrap_matches_the_static_ci_contract(self) -> None:
        content = (REPO_ROOT / "scripts" / "setup_windows.ps1").read_text(encoding="utf-8")
        # windows-static-bootstrap matches the raw script, including line breaks.
        for expected in (
            "Native Windows/Git Bash execution is unsupported",
            "canonical Windows-hosted development path runs inside WSL",
            "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe",
            "Get-AuthenticodeSignature",
            "'--scope', 'user'",
            "'--scope', 'machine'",
        ):
            with self.subTest(expected=expected):
                self.assertIn(expected, content)

if __name__ == "__main__":
    unittest.main()
