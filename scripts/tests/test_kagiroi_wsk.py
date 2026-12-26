# SPDX-License-Identifier: Apache-2.0
"""Synthetic catalogs, argv and status. No Windows code is run by this suite."""
from contextlib import redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_wsk as wsk

builder = runpy.run_path(str(Path(wsk.__file__).with_name("build_compat_rootfs.py")))
install = builder["install_wsk"]


class Wsk(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        app = self.root / "sample.exe"
        app.write_bytes(b"example")
        self.runner = self.root / "kapp"
        self.runner.write_bytes(b"runner")
        chrome = self.root / "usr/bin/winchrome"
        loader = self.root / "usr/lib/wine/wine64-pie"
        arm = self.root / "opt/kagiroi/windows-arm64"
        for path in (chrome, loader, arm / "chrome.exe", arm / "1.2.3.4/chrome.dll",
                     arm / "1.2.3.4/chrome_elf.dll", self.root / "library.dll"):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"example")
        mocks = patch.multiple(wsk, KAPP=self.runner, DATA=self.root, CHROME=str(chrome), LOADER=loader, APP=arm,
                               WINDOW_PAGE=self.root / "opt/kagiroi/Dawn.html")
        mocks.start()
        self.addCleanup(mocks.stop)
        self.digest = hashlib.sha256(app.read_bytes()).hexdigest()
        self.group = {
            "runner_sha256": hashlib.sha256(self.runner.read_bytes()).hexdigest(),
            "wsk_sha256": hashlib.sha256(Path(wsk.__file__).read_bytes()).hexdigest(),
            "apps": {"sample.exe": {"format": "PE32+", "sha256": self.digest},
                     "other.exe": {"format": "ELF64"}, "library.dll": {"format": "DLL", "sha256": self.digest}}}
        self.arm = {"version": "1.2.3.4", "x64": self.group,
                    "sources": {"scripts/kagiroi_wsk.py": self.group["wsk_sha256"]}}

    def deploy(self, x64=None, arm=None):
        install(self.root, x64, arm)
        return json.loads((self.root / "opt/kagiroi/wsk.json").read_bytes())

    def test_windows_archive_must_match_separate_approved_console_collection(self):
        manifest = {"label": "tools", "apps": {"sample.exe": self.group["apps"]["sample.exe"]}}
        raw = json.dumps(manifest).encode()
        approved = {"x64/tools/manifest.json": hashlib.sha384(raw).hexdigest()}
        stamp = dict(manifest, installer_sha256="1" * 64, elf_check_sha256="2" * 64,
                     wsk_sha256=self.group["wsk_sha256"])
        runtime = dict(self.arm, x64=stamp.copy())
        windows = {"BUNDLE": self.runner, "bundle_inputs": lambda _: runtime}
        tools = {"inputs": lambda label: stamp, "directory": lambda label: self.root, "read": lambda *_: raw}
        verify = builder["windows_guest_inputs"]
        with patch.object(runpy, "run_path", return_value=tools):
            self.assertEqual(verify(windows, approved)["runtime"]["x64"], stamp)
            with self.assertRaisesRegex(ValueError, "approval"):
                verify(windows, {})
            runtime["x64"]["wsk_sha256"] = "0" * 64
            with self.assertRaisesRegex(ValueError, "console collection changed"):
                verify(windows, approved)

    def test_arm_entry_uses_own_directory_and_preserves_windows_argv(self):
        folder = self.root / "opt/kagiroi/wsk-arm64"
        (folder / "test dir").mkdir(parents=True)
        exe = "test dir/My Tool.exe"
        names = [exe, "test dir/codec.dll", "helper.exe", "data"]
        for name in names:
            (folder / name).write_bytes(b"example")
        group = {"entries": [exe], "files": {n: {"size": 7, "sha256": self.digest} for n in names}}
        catalog = self.deploy(arm={**self.arm, "browser": "none", "arm64": group})
        self.assertEqual(set(wsk.programs(catalog)), {"my tool.exe", "sample.exe"})
        args = ["", "a b", "--", "日本語", "a;b"]
        with patch.object(wsk, "ARM_FILES", folder), patch.object(wsk.os, "execv") as legacy, \
                patch.object(subprocess, "run") as invoke, redirect_stdout(io.StringIO()):
            self.assertEqual(wsk.main(catalog, ["list"]), 0)
            self.assertEqual(wsk.main(catalog, ["check", "--json"]), 1)
            for request in (["helper.exe"], ["My Tool.exe", "direct-arg"], ["test dir/My Tool.exe"],
                            ["batch", "My Tool.exe", "::", "helper.exe"], ["batch", "sample.exe"],
                            ["batch", "My Tool.exe", "::"], ["My Tool.exe", "--file", "../data"],
                            ["My Tool.exe", "--file"]):
                with self.assertRaises(ValueError):
                    wsk.main(catalog, request)
            invoke.assert_not_called()
            invoke.return_value.returncode = 0
            self.assertEqual(wsk.main(catalog, ["run", "MY TOOL.exe", "--", *args]), 0)
            launch, wait = invoke.call_args_list
            self.assertEqual(wait.args[0], ["/usr/lib/wine/wineserver64", "-w"])
            self.assertEqual(launch.kwargs["cwd"], folder / "test dir")
            argv, env, loader = launch.args[0], launch.kwargs["env"], str(wsk.LOADER)
            self.assertEqual(argv, [loader, "Z:" + str(folder / exe).replace("/", "\\"), *args])
            self.assertEqual(env["WINEPREFIX"], wsk.arm_prefix(catalog["arm64"]))
            self.assertNotEqual(env["WINEPREFIX"], wsk.arm_prefix({**catalog["arm64"], "loader": "0" * 64}))
            self.assertEqual(env["WINELOADER"], loader)
            self.assertEqual(env["PWD"], str(folder / "test dir"))
            tool = wsk.programs(catalog)["my tool.exe"]
            self.assertEqual(wsk.command(catalog, tool, ["--file", "data", "--", "data"])[2:],
                             ["Z:" + str(folder / "data").replace("/", "\\"), "data"])
            legacy.assert_not_called()
            invoke.reset_mock()
            invoke.return_value.returncode = 17
            request = ["batch", "My Tool.exe", "--", "one", "::", "My Tool.exe", "--", "two"]
            self.assertEqual(wsk.main(catalog, request), 17)
            self.assertEqual(invoke.call_count, 2)
            invoke.reset_mock()
            invoke.return_value.returncode = 0
            self.assertEqual(wsk.main(catalog, request), 0)
            self.assertEqual([c.args[0][-1] for c in invoke.call_args_list], ["one", "two", "-w"])
            invoke.reset_mock()
            for path in [wsk.LOADER, *(folder / n for n in names)]:
                path.write_bytes(b"example2")
                with self.assertRaisesRegex(ValueError, "changed"):
                    wsk.main(catalog, ["My Tool.exe"])
                path.write_bytes(b"example")
            invoke.assert_not_called()

    def test_two_programs_reuse_services_and_one_verified_file_set(self):
        group = {"entries": ["a.exe", "b.exe"], "files": {
            n: {"size": 7, "sha256": self.digest} for n in ("a.exe", "b.exe", "app.dll")}}
        catalog = self.deploy(arm={**self.arm, "browser": "none", "arm64": group})
        with patch.object(wsk, "verified") as check, patch.object(subprocess, "run") as run, redirect_stdout(io.StringIO()):
            run.return_value.returncode = 0
            self.assertEqual(wsk.main(catalog, ["batch", "a.exe", "::", "b.exe"]), 0)
            self.assertEqual(check.call_count, 4)
            first, second, wait = run.call_args_list
            self.assertEqual(first.kwargs["env"]["WINEPREFIX"], second.kwargs["env"]["WINEPREFIX"])
            self.assertEqual(wait.args[0][-1], "-w")
            self.assertNotEqual(first.args[0][1], second.args[0][1])

    def test_work_directory_is_private_scoped_and_never_selected_by_an_argument(self):
        group = {"entries": ["a.exe", "b.exe"], "files": {
            n: {"size": 7, "sha256": self.digest} for n in ("a.exe", "b.exe")}}
        catalog = self.deploy(arm={**self.arm, "browser": "none", "arm64": group})
        package = catalog["arm64"]
        prefix = str(self.root / "apps")
        with patch.object(wsk, "arm_prefix", return_value=prefix), patch.object(wsk, "verified"), \
                patch.object(subprocess, "run") as run, redirect_stdout(io.StringIO()):
            run.return_value.returncode = 0
            for request in (["--work"], ["--work", "check"], ["--work", "sample.exe"],
                            ["--work", "batch", "a.exe", "::", "bad"]):
                with self.assertRaises(ValueError):
                    wsk.main(catalog, request)
            run.assert_not_called()
            work = self.root / "apps-work"
            self.assertFalse(work.exists())
            self.assertEqual(wsk.main(catalog, ["a.exe", "--", "--work"]), 0)
            self.assertFalse(work.exists())
            run.reset_mock()
            self.assertEqual(wsk.main(catalog, ["--work", "batch", "a.exe", "::", "b.exe"]), 0)
            first, second, waiter = run.call_args_list
            self.assertEqual(first.kwargs["pass_fds"], second.kwargs["pass_fds"])
            self.assertNotIn("pass_fds", waiter.kwargs)
            for call in (first, second):
                self.assertEqual(call.kwargs["cwd"], work)
                self.assertEqual(call.kwargs["env"]["PWD"], str(work))
            (work / "saved").write_bytes(b"example")
            self.assertEqual(wsk.main(catalog, ["--work", "a.exe"]), 0)
            self.assertEqual((wsk.work_directory(package) / "saved").read_bytes(), b"example")
            work.chmod(0o755)
            with self.assertRaises(ValueError):
                wsk.work_directory(package)
            work.rename(self.root / "old")
            work.symlink_to(self.root)
            with self.assertRaises(ValueError):
                wsk.work_directory(package)

    def test_helper_wait_requires_eof_and_preserves_the_original_exit_code(self):
        from contextlib import redirect_stderr

        reader, writer = os.pipe()
        with patch.object(subprocess, "run"), redirect_stderr(io.StringIO()) as errors:
            try:
                wsk.wait_for_helpers({"WINESERVER": "test"}, reader, timeout=0)
                self.assertIn("shutdown not confirmed", errors.getvalue())
            finally:
                os.close(writer)
            errors.truncate(0)
            try:
                wsk.wait_for_helpers({"WINESERVER": "test"}, reader, timeout=0.1)
                self.assertEqual(errors.getvalue(), "")
            finally:
                os.close(reader)
        group = {"entries": ["a.exe"], "files": {"a.exe": {"size": 7, "sha256": self.digest}}}
        catalog = self.deploy(arm={**self.arm, "browser": "none", "arm64": group})
        with patch.object(wsk, "verified"), redirect_stderr(io.StringIO()) as errors, \
                patch.object(subprocess, "run", side_effect=[subprocess.CompletedProcess([], -9),
                                                           subprocess.TimeoutExpired([], 8)]):
            self.assertEqual(wsk.main(catalog, ["a.exe"]), 137)
            self.assertIn("shutdown not confirmed", errors.getvalue())

    def test_display_ready_line_is_bounded_even_when_split(self):
        with patch.object(wsk.select, "poll") as poll, patch.object(os, "read") as read:
            poll.return_value.poll.return_value = [(1, wsk.select.POLLIN)]
            read.side_effect = [b"2", b"5", b"\n"]
            self.assertEqual(wsk.display_number(1), ":25")
            for fragments in ([b"4", b""], [b"65536\n"], [b"7\n8\n"], [b"123456"]):
                read.side_effect = fragments
                with self.assertRaises(ValueError):
                    wsk.display_number(1)
            poll.return_value.poll.return_value = []
            with self.assertRaisesRegex(ValueError, "timed out"):
                wsk.display_number(1)

    def test_window_server_requires_readiness_is_local_and_stops_its_child(self):
        with patch.object(subprocess, "Popen") as start:
            server = start.return_value
            server.poll.return_value = None

            def ready(argv, **kwargs):
                self.assertEqual(argv[0], "/usr/bin/Xwayland")
                self.assertNotIn("-ac", argv)
                self.assertEqual(argv[argv.index("-nolisten") + 1], "tcp")
                auth = Path(argv[argv.index("-auth") + 1])
                self.assertEqual(auth.stat().st_mode & 0o777, 0o600)
                self.assertNotIn("DISPLAY", kwargs["env"])
                self.assertEqual(kwargs["env"]["WAYLAND_DISPLAY"], "wayland-0")
                os.write(kwargs["pass_fds"][0], b"26\n")
                return server

            start.side_effect = ready
            with wsk.window_server() as (owner, display):
                self.assertIs(owner, server)
                self.assertEqual(display["DISPLAY"], ":26")
                path = Path(display["XAUTHORITY"])
                self.assertTrue(path.exists())
                resources = Path(display["XENVIRONMENT"])
                self.assertEqual(resources.parent, path.parent)
                self.assertEqual(resources.parent.stat().st_mode & 0o077, 0)
                self.assertIn("Xft.antialias: true", resources.read_text())
                self.assertIn("Xcursor.size: 24", resources.read_text())
            self.assertFalse(path.exists())
            self.assertFalse(resources.exists())
            server.terminate.assert_called_once()
            server.wait.assert_called_once()
            start.side_effect = None
            with self.assertRaisesRegex(ValueError, "did not open"):
                with wsk.window_server():
                    self.fail("server never reported ready")
            self.assertEqual(server.terminate.call_count, 2)

    def test_window_route_is_selected_only_for_the_declared_gui(self):
        group = {"entries": ["a.exe", "b.exe"], "gui": ["a.exe"], "files": {
            n: {"size": 7, "sha256": self.digest} for n in ("a.exe", "b.exe")}}
        catalog = self.deploy(arm={**self.arm, "browser": "none", "arm64": group})
        with patch.object(wsk, "verified"), patch.object(wsk, "window_server") as window, \
                patch.object(wsk, "arm_prefix", return_value=str(self.root / "prefix")), \
                patch.object(wsk, "desktop_bounds", return_value=(848, 636)) as bounds, \
                patch.object(subprocess, "run") as xprop, \
                patch.object(wsk, "run_jobs", return_value=0) as run:
            window.return_value.__enter__.return_value = (window, {"DISPLAY": ":12"})
            self.assertEqual(wsk.main(catalog, ["b.exe"]), 0)
            window.assert_not_called()
            bounds.assert_not_called()
            xprop.assert_not_called()
            self.assertEqual(run.call_args.args[2]["KAGIROI_WSK_HEADLESS"], "1")
            self.assertEqual(wsk.main(catalog, ["A.exe"]), 0)
            xprop.assert_called_once_with(["/usr/bin/xprop", "-root", "-f", "_NET_WORKAREA", "32c",
                                           "-set", "_NET_WORKAREA", "0,0,848,636"],
                                          env={"DISPLAY": ":12"}, stdin=subprocess.DEVNULL,
                                          timeout=4, check=True)
            self.assertEqual(run.call_args.args[2]["DISPLAY"], ":12")
            self.assertNotIn("KAGIROI_WSK_HEADLESS", run.call_args.args[2])
            self.assertEqual(run.call_args.args[2]["KAGIROI_WSK_FONTS"], "1")

            self.assertTrue(run.call_args.args[2]["WINEPREFIX"].endswith("-gui-12"))
            self.assertIs(run.call_args.kwargs["server"], window)
            run.reset_mock()
            xprop.side_effect = subprocess.CalledProcessError(1, "xprop")
            with self.assertRaises(subprocess.CalledProcessError):
                wsk.main(catalog, ["A.exe"])
            run.assert_not_called()

    def test_gui_prefix_draws_its_own_frames_and_preserves_existing_settings(self):
        prefix = str(self.root / "app")
        registry = Path(wsk.gui_prefix(prefix, ":5")) / "user.reg"
        self.assertEqual(registry.parent.stat().st_mode & 0o777, 0o700)
        self.assertEqual(registry.stat().st_mode & 0o777, 0o600)
        self.assertIn('[Software\\\\Wine\\\\X11 Driver]\n"Managed"="N"\n"Decorated"="N"', registry.read_text())
        self.assertNotIn("ShowSystray", registry.read_text())
        browser = Path(wsk.gui_prefix(prefix, ":6", browser=True)) / "user.reg"
        self.assertIn('"ShowSystray"="N"', browser.read_text())
        registry.write_bytes(b"existing")
        self.assertEqual(Path(wsk.gui_prefix(prefix, ":5")), registry.parent)
        self.assertEqual(registry.read_bytes(), b"existing")
        registry.unlink()
        registry.symlink_to(self.runner)
        with self.assertRaises(ValueError):
            wsk.gui_prefix(prefix, ":5")
        self.assertEqual(self.runner.read_bytes(), b"runner")

    def test_unmapped_probe_uses_bounds_instead_of_monitor_and_acknowledges_ping(self):
        def event(obj, op, data=b""):
            return struct.pack("<IHH", obj, op, len(data) + 8) + data

        def interface(number, name, version):
            raw = name.encode() + b"\0"
            return event(2, 0, struct.pack("<II", number, len(raw)) + raw
                         + b"\0" * (-len(raw) % 4) + struct.pack("<I", version))

        def probe(wire):
            with patch.object(wsk.socket, "socket") as create:
                connection = create.return_value.__enter__.return_value
                incoming = io.BytesIO(wire)
                connection.recv.side_effect = lambda n: incoming.read(min(n, 3))
                actual = wsk.desktop_bounds()
                connection.connect.assert_called_once_with("/run/user/0/wayland-0")
                create.return_value.__exit__.assert_called_once()
                return actual, [call.args[0] for call in connection.sendall.call_args_list]

        serial = struct.pack("<I", 123)
        start = (interface(19, "wl_compositor", 5) + interface(5, "wl_output", 2)
                 + interface(31, "xdg_wm_base", 7) + event(3, 0, serial) + event(5, 0, serial))
        end = event(8, 0, bytes(12)) + event(7, 0, serial)
        for size in ((1856, 996), (1216, 636), (993, 777)):
            actual, sent = probe(start + event(8, 2, struct.pack("<ii", *size)) + end)
            self.assertEqual(actual, size)
            self.assertIn(event(5, 3, serial), sent)
            self.assertIn(event(7, 4, serial), sent)
            self.assertIn(event(6, 6), sent)
            self.assertNotIn((6, 1), [struct.unpack("<IH", msg[:6]) for msg in sent])
            self.assertEqual(sent[-4:], [event(i, 0) for i in (8, 7, 6, 5)])
        scaled = interface(11, "zxdg_output_manager_v1", 3) + start
        reply = event(8, 2, struct.pack("<ii", 1355, 975)) + end
        for size, expected in [((1536, 864), (1355, 864)), ((960, 540), (960, 540)),
                               ((1600, 1024), (1355, 975))]:
            actual, sent = probe(scaled + event(11, 1, struct.pack("<ii", *size)) + reply)
            self.assertEqual(actual, expected)
            self.assertIn(event(10, 1, struct.pack("<II", 11, 9)), sent)
            self.assertEqual(sent[-2:], [event(11, 0), event(10, 0)])
        for wire in (start + end, event(8, 2, struct.pack("<ii", 900, 600)) + start + end,
                     scaled + reply, scaled + event(11, 1, struct.pack("<ii", -1, 1)) + reply,
                     start + event(8, 2, struct.pack("<ii", 0, 500)) + end,
                     start + event(8, 2, struct.pack("<ii", 32768, 800)) + end,
                     start[:-1], start + bytes(8), event(1, 0), event(3, 0, serial),
                     interface(2, "xdg_wm_base", 3), event(1, 1, serial) * 128):
            with self.assertRaises(ValueError):
                probe(wire)

    def test_window_outlives_launcher_until_last_writer_or_display_failure(self):
        with patch.object(wsk.select, "poll") as poll, patch.object(subprocess, "run") as run:
            server = run.return_value
            server.poll.return_value = None
            # More than eight seconds at the 250 ms polling interval.
            poll.return_value.poll.side_effect = [[]] * 40 + [[(13, wsk.select.POLLHUP)]]
            wsk.wait_for_helpers({"WINESERVER": "test"}, 13, server=server)
            self.assertEqual(poll.return_value.poll.call_count, 41)
            run.assert_called_once()
            server.poll.return_value = 1
            with self.assertRaisesRegex(ValueError, "Xwayland exited"):
                wsk.wait_for_helpers({"WINESERVER": "test"}, 13, server=server)

    def test_arm_names_are_portable_unambiguous_and_bounded(self):
        for names in (["a.exe", "A.EXE"], ["a.exe", "../x"], ["a.exe", "bad./x"],
                      ["a.exe", "NUL.dat"], ["a.exe", "A.exe/b"], ["a.exe", "D/b", "d/a"],
                      ["a.exe", "file:x"], ["chrome.exe"], ["-flag.exe"]):
            with self.subTest(names=names), self.assertRaises(ValueError):
                wsk.arm_paths({n: {"size": 0, "sha256": self.digest} for n in names}, names[:1])
        with self.assertRaises(ValueError):
            wsk.arm_paths({"a.exe": {"size": wsk.ARM_LIMIT + 1, "sha256": self.digest}}, ["a.exe"])

    def test_chromium_diagnostic_does_not_register_as_google_chrome(self):
        folder = self.root / "opt/kagiroi/chromium-arm64"
        folder.mkdir()
        for name in ("chrome.exe", "chrome.dll", "chrome_elf.dll"):
            (folder / name).write_bytes(b"separate")
        catalog = self.deploy(arm={**self.arm, "browser": "chromium_snapshot"})
        self.assertIsNone(catalog["chrome"])
        self.assertEqual(set(wsk.programs(catalog)), {"sample.exe"})
        with patch.object(wsk, "CHROMIUM", folder):
            self.assert_window(catalog, folder, True)

    def test_offline_window_checks_google_chrome_and_preserves_process_model(self):
        self.assert_window(self.deploy(arm=self.arm), wsk.APP, False)

    def assert_window(self, catalog, root, diagnostic):
        with patch.object(wsk, "run_window", return_value=17) as launch, redirect_stdout(io.StringIO()), \
                patch.object(wsk, "desktop_bounds", side_effect=[(1856, 996), (1216, 636)]) as sizes:
            for args in (["window", "https://example.invalid/"], ["window", "--single-process"],
                         ["window", "--no-sandbox"], ["window", "--trace"], ["--work", "window"]):
                with self.assertRaises(ValueError):
                    wsk.main(catalog, args)
            for official, snapshot in ((None, None), (self.arm, self.arm)):
                with self.assertRaises(ValueError):
                    wsk.main(dict(catalog, chrome=official, chromium=snapshot), ["window"])
            launch.assert_not_called()
            with patch.dict(os.environ, KAGIROI_WSK_HEADLESS="1", DISPLAY=":95", WINEPREFIX="other"):
                self.assertEqual(wsk.main(catalog, ["window"]), 17)
            jobs, _, env, cwd, _ = launch.call_args.args
            self.assertTrue(launch.call_args.kwargs["browser"])
            self.assertEqual(launch.call_args.kwargs["bounds"], (1856, 996))
            self.assertEqual(cwd, root)
            self.assertNotIn("KAGIROI_WSK_HEADLESS", env)
            self.assertNotIn("DISPLAY", env)
            self.assertNotEqual(env["WINEPREFIX"], "other")
            self.assertEqual(len(jobs), 1)
            argv = jobs[0][1]
            self.assertEqual(argv[:2], [str(wsk.LOADER), "Z:" + str(root / "chrome.exe").replace("/", "\\")])
            self.assertEqual("--single-process" in argv, diagnostic)
            self.assertEqual("--in-process-gpu" in argv, not diagnostic)
            self.assertEqual("--disable-gpu" in argv, diagnostic)
            self.assertEqual("--use-gl=angle" in argv, not diagnostic)
            self.assertEqual("--use-angle=swiftshader" in argv, not diagnostic)
            self.assertNotIn("--no-sandbox", argv)
            self.assertNotIn("--headless", argv)
            self.assertIn("--host-resolver-rules=MAP * ~NOTFOUND", argv)
            self.assertIn("--disable-background-networking", argv)
            self.assertIn("--disable-sync", argv)
            self.assertIn("--window-position=0,0", argv)
            self.assertIn("--window-size=1856,996", argv)
            self.assertFalse(any(arg.startswith(("--app=", "--start-maximized", "--disable-infobars",
                                                 "--test-type", "--kiosk")) for arg in argv))
            self.assertEqual(argv[-1], "file:///Z:" + str(wsk.WINDOW_PAGE))
            self.assertEqual(wsk.WINDOW_PAGE.stat().st_mode & 0o777, 0o444)
            self.assertEqual(wsk.WINDOW_PAGE.read_bytes(), wsk.RENDER_PAGE.encode())
            self.assertEqual(wsk.main(catalog, ["window"]), 17)
            self.assertIn("--window-size=1216,636", launch.call_args.args[0][0][1])
            self.assertEqual(sizes.call_count, 2)
            launch.reset_mock()
            libs = root if diagnostic else root / self.arm["version"]
            wsk.WINDOW_PAGE.chmod(0o644)
            for path in (wsk.WINDOW_PAGE, wsk.LOADER, root / "chrome.exe", libs / "chrome.dll", libs / "chrome_elf.dll"):
                original = path.read_bytes()
                path.write_bytes(original + b"changed")
                with self.assertRaises(ValueError):
                    wsk.main(catalog, ["window"])
                path.write_bytes(original)
            launch.assert_not_called()

    def test_only_pe_programs_are_exposed(self):
        catalog = self.deploy(arm=self.arm)
        self.assertEqual(set(wsk.programs(catalog)), {"chrome.exe", "sample.exe"})
        self.assertEqual((self.root / "opt/kagiroi/wsk.py").stat().st_mode & 0o777, 0o444)
        self.assertEqual((self.root / "usr/bin/wsk").stat().st_mode & 0o777, 0o755)
        with self.assertRaisesRegex(ValueError, "occupied"):
            self.deploy(arm=self.arm)
        for name in ("library.dll", "other.exe", "../sample.exe", "/opt/sample.exe"):
            with self.assertRaises(ValueError):
                wsk.main(catalog, [name])
        catalog["console"]["CHROME.EXE"] = self.digest
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            wsk.programs(catalog)

    def test_console_preserves_arguments_as_data(self):
        catalog = self.deploy(x64=self.group)
        text = '# 観測 [星](https://example.org/?) "quoted"'
        with patch.object(wsk.os, "execv") as launch:
            wsk.main(catalog, ["SAMPLE.EXE", "--text", text, "--", "--file", "foo"])
        launch.assert_called_once_with(str(self.runner),
                                       [str(self.runner), "sample.exe", "--text", text, "--", "--file", "foo"])
        with self.assertRaisesRegex(ValueError, "expected"):
            wsk.main(catalog, ["sample.exe", "--file", "/tmp/input"])

    def test_program_or_runner_change_refuses_launch(self):
        catalog = self.deploy(x64=self.group)
        for name in ("sample.exe", "kapp"):
            path = self.root / name
            before = path.read_bytes()
            path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "changed"):
                wsk.main(catalog, ["sample.exe"])
            path.write_bytes(before)

    def test_dll_selection_is_explicit_and_checked(self):
        catalog = self.deploy(x64=self.group)
        item = wsk.programs(catalog)["sample.exe"]
        opts = ["--lib", "LIBRARY.DLL"]
        self.assertEqual(wsk.command(catalog, item, opts)[2:], ["--lib", "library.dll", "--no-input"])
        for invalid in (opts + opts, ["--lib"], ["--lib", "../library.dll"], ["--lib", "other.exe"]):
            with self.assertRaisesRegex(ValueError, "installed DLL"):
                wsk.command(catalog, item, invalid)
        (self.root / "library.dll").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed"):
            wsk.command(catalog, item, opts)

    def test_file_is_a_distinct_checked_snapshot_not_a_host_path(self):
        sample = self.root / "inputs" / "flight.md"
        sample.parent.mkdir()
        sample.write_bytes(b"example")
        self.group["inputs"] = {"flight.md": {"sha256": self.digest}}
        catalog = self.deploy(arm=self.arm)
        item = wsk.programs(catalog)["sample.exe"]
        opts = ["--file", "Flight.MD"]
        self.assertEqual(wsk.command(catalog, item, ["--lib", "library.dll", *opts, "--", "flight.md"])[2:],
                         ["--lib", "library.dll", "--file", str(sample), "--no-input", "--", "flight.md"])
        for invalid in (opts + opts, ["--file"], ["--file", "../flight.md"], ["--file", str(sample)]):
            with self.assertRaisesRegex(ValueError, "installed input"):
                wsk.command(catalog, item, invalid)
        sample.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed"):
            wsk.command(catalog, item, opts)
        sample.unlink()
        sample.symlink_to(self.root / "sample.exe")
        with self.assertRaisesRegex(ValueError, "missing"):
            wsk.command(catalog, item, opts)
        catalog["inputs"]["FLIGHT.md"] = self.digest
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            wsk.command(catalog, item, opts)

    def test_arm_page_command_has_fixed_arguments(self):
        del self.arm["x64"]
        catalog = self.deploy(arm=self.arm)
        with patch.object(wsk.os, "execv") as launch:
            wsk.main(catalog, ["chrome.exe"])
            launch.assert_called_once_with(wsk.CHROME, [wsk.CHROME, "page"])
        with self.assertRaisesRegex(ValueError, "bundled"):
            wsk.main(catalog, ["chrome.exe", "https://example.org/"])

    def test_probe_does_not_launch_other_console_programs(self):
        catalog = self.deploy(x64=self.group)
        with patch.object(subprocess, "run") as invoke, redirect_stdout(io.StringIO()) as output:
            self.assertEqual(wsk.main(catalog, ["check", "--json"]), 1)
        invoke.assert_not_called()
        record = json.loads(output.getvalue())
        self.assertEqual(record["programs"][0]["state"], "untested")
        self.assertFalse(record["release_proof"] or record["acceptance_eligible"])

    def test_arm_integrity_is_checked_before_auto_probe(self):
        catalog = self.deploy(arm=self.arm)
        item = wsk.programs(catalog)["chrome.exe"]
        with patch.object(subprocess, "run") as invoke:
            for path in (Path(wsk.CHROME), wsk.LOADER, wsk.APP / "chrome.exe",
                         wsk.APP / "1.2.3.4/chrome.dll", wsk.APP / "1.2.3.4/chrome_elf.dll"):
                path.write_bytes(b"modified")
                self.assertEqual(wsk.probe(catalog, item)["state"], "unavailable")
                path.write_bytes(b"example")
            invoke.assert_not_called()

    def test_status_distinguishes_conversion_from_win32_startup_failure(self):
        catalog = self.deploy(arm=self.arm)
        results = [subprocess.CompletedProcess([], 0, b"<h1>Kagiroi &amp; Dawn</h1>\r\n", b""),
                   subprocess.CompletedProcess([], 1, b"", b"failed to map the shared user data: c000000d")]
        with patch.object(wsk, "MD4C", self.digest), patch.object(subprocess, "run", side_effect=results), \
                redirect_stdout(io.StringIO()) as output:
            self.assertEqual(wsk.main(catalog, ["check", "--json"]), 1)
        self.assertEqual([(r["state"], r["exit"]) for r in json.loads(output.getvalue())["programs"]],
                         [("html-ok", 0), ("shared-page-blocked", 1)])

    def test_zero_exit_does_not_substitute_for_html_or_dom(self):
        catalog = self.deploy(arm=self.arm)
        with patch.object(wsk, "MD4C", self.digest), patch.object(
                subprocess, "run", return_value=subprocess.CompletedProcess([], 0, b"", b"")):
            for item in wsk.programs(catalog).values():
                self.assertEqual(wsk.probe(catalog, item)["state"], "unexpected-output")

    def test_wrong_builder_and_linked_directory_fail_before_staging(self):
        with self.assertRaisesRegex(ValueError, "launcher"):
            self.deploy(x64=dict(self.group, wsk_sha256="stale"))
        (self.root / "opt/kagiroi/wsk.json").symlink_to(self.root / "other")
        with self.assertRaisesRegex(ValueError, "occupied"):
            self.deploy(arm=self.arm)
        self.assertFalse((self.root / "usr/bin/wsk").exists())


if __name__ == "__main__":
    unittest.main()
