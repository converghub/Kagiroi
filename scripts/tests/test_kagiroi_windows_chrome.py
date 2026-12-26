# SPDX-License-Identifier: Apache-2.0
"""Exercise synthetic, non-executable Windows application data without launching Wine."""

import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_windows_chrome as chrome


class ChromeProfile(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.stage = self.root / "stage"
        for name in ("wine64", "wineserver64"):
            wine = self.stage / "usr/lib/wine" / name
            wine.parent.mkdir(exist_ok=True, parents=True)
            wine.touch()
        self.bundle = self.root / "guest.zip"
        self.arch = self.root / "fixture.7z"
        self.probe = self.root / "reader"
        self.probe.write_bytes(b"\x7fELF\x02\x01\x01" + bytes(9) + b"\x02\0\xb7\0" + bytes(44))
        with tarfile.open(self.arch, "w") as fixture:
            for name in ("chrome.exe", f"{chrome.VERSION}/chrome.dll", f"{chrome.VERSION}/chrome_elf.dll"):
                entry = tarfile.TarInfo("Chrome-bin/" + name)
                entry.size = 4
                fixture.addfile(entry, io.BytesIO(b"test"))
        self.loader = b"loader"
        changes = patch.multiple(chrome, PROBE=self.probe, ARCHIVE_SIZE=self.arch.stat().st_size,
                                 LOADER_HASH=hashlib.sha256(self.loader).hexdigest(),
                                 ARCHIVE_SHA256=hashlib.sha256(self.arch.read_bytes()).hexdigest())
        changes.start()
        self.addCleanup(changes.stop)
        chrome.pack(self.arch, self.bundle, self.loader)

    def native_fixture(self):
        source = self.root / "runtime"
        source.mkdir()
        old, new, staged = {}, {}, {}
        self.assertEqual(set(chrome.WINE_NATIVE), set(chrome.WINE_ORIGINAL) | set(chrome.WINE_ADDITIONS))
        self.assertFalse(set(chrome.WINE_ORIGINAL) & set(chrome.WINE_ADDITIONS))
        self.assertEqual(set(chrome.WINE_NATIVE), {"wineserver64", "ntdll.so", "ntdll.dll.so",
                                                   "kernelbase.dll.so", "kernel32.dll.so", "setupapi.dll.so",
                                                   "user32.dll.so", "win32u.so", "nsiproxy.so", "cmd.exe.so",
                                                   "advapi32.dll.so", "gdi32.dll.so", "crypt32.dll.so",
                                                   "bcrypt.dll.so", "rsaenh.dll.so", "bcryptprimitives.dll",
                                                   "bcryptprimitives.dll.so", "wsk-verify.exe"})
        for name in chrome.WINE_NATIVE:
            directory = chrome.WINE_ADDITIONS.get(
                name, "usr/lib/wine" if name == "wineserver64" else chrome.WINE_LIB)
            path = self.stage / directory / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if name not in chrome.WINE_ADDITIONS:
                path.write_bytes(("package " + name).encode())
                old[name] = chrome.sha(path)
            (source / name).write_bytes(("native " + name).encode())
            new[name], staged[name] = chrome.sha(source / name), path
        changes = patch.multiple(chrome, WINE_ORIGINAL=old, WINE_NATIVE=new)
        changes.start()
        self.addCleanup(changes.stop)
        archive = self.root / "native.zip"
        chrome.pack(self.arch, archive, self.loader, runtime=source)
        return source, archive, staged

    @staticmethod
    def pe(*, dll=False, machine=0xaa64, subsystem=3):
        data = bytearray(512)
        data[:2] = b"MZ"
        data[60] = 64
        data[64:70] = b"PE\0\0" + machine.to_bytes(2, "little")
        data[70] = 1
        data[84] = 240
        data[86:90] = bytes([2, 0x20 if dll else 0, 11, 2])
        data[156] = subsystem
        return bytes(data)

    def test_arm_apps_without_browser_reproduce_and_stage_only_selected_programs(self):
        runtime, _, _ = self.native_fixture()
        self.probe.unlink()
        folder = self.root / "apps"
        work = folder / "bin/sub"
        work.mkdir(parents=True)
        source = {"道具.exe": self.pe(), "gui.exe": self.pe(subsystem=2),
                  "codec.dll": self.pe(dll=True), "data.txt": b"test"}
        for name, data in source.items():
            (work / name).write_bytes(data)
        (folder / ".DS_Store").write_bytes(b"metadata")
        first, second = self.root / "a.zip", self.root / "b.zip"
        entry = "bin/sub/道具.exe"
        for path in (first, second):
            chrome.pack(None, path, self.loader, runtime=runtime, app_dir=folder, entries=[entry])
            os.utime(work / "codec.dll", (1000000000, 1000000000))
        self.assertEqual(first.read_bytes(), second.read_bytes())
        with zipfile.ZipFile(first) as z:
            self.assertEqual({i.date_time for i in z.infolist()}, {(1980, 1, 1, 0, 0, 0)})
        profile = chrome.bundle_inputs(first)
        self.assertEqual(profile["browser"], "none")
        self.assertEqual(profile["arm64"]["entries"], [entry])
        self.assertEqual(profile["arm64"]["gui"], [])
        mask = os.umask(0o077)
        try:
            chrome.install(self.stage, first)
        finally:
            os.umask(mask)
        self.assertFalse((self.stage / chrome.TARGET).exists())
        dest = self.stage / chrome.ARM_DIR
        self.assertFalse((dest / ".DS_Store").exists())
        for directory in (dest.parent.parent, dest.parent, dest, dest / "bin", dest / "bin/sub"):
            self.assertEqual(directory.stat().st_mode & 0o777, 0o755)
        for name, data in source.items():
            path = dest / "bin/sub" / name
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(path.stat().st_mode & 0o777, 0o444)

    def test_windowed_entry_matches_validated_subsystem_at_installation(self):
        runtime, _, _ = self.native_fixture()
        folder = self.root / "apps"
        folder.mkdir()
        (folder / "window.exe").write_bytes(self.pe(subsystem=2))
        (folder / "tool.exe").write_bytes(self.pe())
        path = self.root / "gui.zip"
        chrome.pack(None, path, self.loader, runtime=runtime, app_dir=folder, entries=["tool.exe", "window.exe"])
        self.assertEqual(chrome.bundle_inputs(path)["arm64"]["gui"], ["window.exe"])
        changed = self.root / "changed.zip"
        with zipfile.ZipFile(path) as src, zipfile.ZipFile(changed, "w") as dst:
            for item in src.namelist():
                data = src.read(item)
                if item == chrome.MARKER:
                    profile = json.loads(data)
                    profile["arm64"]["gui"] = ["tool.exe"]
                    data = json.dumps(profile, sort_keys=True).encode()
                dst.writestr(item, data)
        with self.assertRaisesRegex(ValueError, "subsystem"):
            chrome.install(self.stage, changed)
        self.assertFalse((self.stage / chrome.ARM_DIR).exists())

    def control_shell(self, shell, loader):
        # Exercise the guest supervisor with a local stand-in for Wine.
        return (shell.replace("/" + chrome.LOADER, str(loader))
                .replace("/usr/lib/wine/wineserver64", "/usr/bin/true")
                .replace("/usr/bin/python3.11", '"'+sys.executable+'"')
                .replace("/opt/kagiroi/wsk.py", str(chrome.WSK)))

    def test_standalone_controls_do_not_depend_on_a_browser(self):
        loader = self.root / "print-args"
        loader.write_text('#!/bin/bash\nprintf "%s %s\\n" "${KAGIROI_WSK_PERF:-0}" "$1"\n')
        loader.chmod(0o700)
        shell = self.control_shell(chrome.launcher(False), loader)
        for name, flag in (("verify", "0"), ("perf", "1")):
            result = subprocess.run(["/bin/bash", "-c", shell, "winchrome", name],
                                    env={}, capture_output=True, check=True, text=True)
            self.assertEqual(result.stdout.strip(), flag + r" Z:\usr\lib\wine\wsk-verify.exe")

    def test_check_page_keeps_the_loader_as_the_timed_process(self):
        app = self.root / chrome.TARGET
        app.mkdir(parents=True)
        (app / "chrome.exe").touch()
        loader = self.root / "print-loader-pid"
        loader.write_text("#!/bin/bash\necho $$\n")
        loader.chmod(0o700)
        shell = self.control_shell(chrome.LAUNCH, loader).replace("/" + chrome.TARGET, str(app))
        with subprocess.Popen(["/bin/bash", "-c", shell, "winchrome", "page"],
                              stdout=subprocess.PIPE, text=True, env={}) as child:
            out, _ = child.communicate(timeout=5)
            self.assertEqual(child.returncode, 0)
            self.assertEqual(out.strip(), str(child.pid))

    def test_control_waits_for_writer_and_preserves_failure(self):
        marker = self.root / "child.done"
        loader = self.root / "patient-wine"
        loader.write_text("#!/bin/bash\n(sleep .2 && touch '" + str(marker)
                          + "') </dev/null >/dev/null 2>&1 &\nexit 17\n")
        loader.chmod(0o700)
        run = subprocess.run(["/bin/bash", "-c", self.control_shell(chrome.launcher(False), loader),
                              "winchrome", "verify"], capture_output=True, timeout=5, env={})
        self.assertEqual(run.returncode, 17, run.stderr)
        self.assertEqual(run.stderr, b"")
        self.assertTrue(marker.is_file())

    def test_app_rejects_wrong_machine_dll_substitution_bad_path_and_links(self):
        directory = self.root / "programs"
        directory.mkdir()
        exe = directory / "a.exe"
        for data in (self.pe(dll=True), self.pe(machine=0x8664), self.pe(subsystem=1), b"MZ"):
            exe.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "desktop PE"):
                chrome.app_bundle(directory, ["a.exe"])
        exe.write_bytes(self.pe())
        for entries in ([], ["a.exe", "a.exe"], ["../a.exe"], ["missing.exe"]):
            with self.assertRaises(ValueError):
                chrome.app_bundle(directory, entries)
        link = directory / "codec.dll"
        link.symlink_to(self.probe)
        with self.assertRaisesRegex(ValueError, "link"):
            chrome.app_bundle(directory, ["a.exe"])
        link.unlink()
        link.write_bytes(self.pe())
        with self.assertRaisesRegex(ValueError, "desktop PE"):
            chrome.app_bundle(directory, ["a.exe"])

    def test_app_dependency_change_rejected_before_install(self):
        runtime, _, _ = self.native_fixture()
        folder = self.root / "app"
        folder.mkdir()
        (folder / "main.exe").write_bytes(self.pe())
        (folder / "dep.dll").write_bytes(self.pe(dll=True))
        archive, changed = self.root / "app.zip", self.root / "changed.zip"
        chrome.pack(self.arch, archive, self.loader, runtime=runtime, app_dir=folder, entries=["main.exe"])
        with zipfile.ZipFile(archive) as src, zipfile.ZipFile(changed, "x") as dst:
            for name in src.namelist():
                data = src.read(name)
                dst.writestr(name, data[:-1] + b"x" if name.endswith("dep.dll") else data)
        with self.assertRaisesRegex(ValueError, "changed ARM64"):
            chrome.install(self.stage, changed)
        self.assertFalse((self.stage / chrome.ARM_DIR).exists())
        self.assertFalse((self.stage / chrome.LOADER).exists())

    def engine_fixture(self):
        runtime, _, _ = self.native_fixture()
        snapshot = self.root / "chrome-win.zip"
        with zipfile.ZipFile(snapshot, "x") as package:
            for name in chrome.ENGINE_FILES:
                package.writestr("chrome-win/" + name, name.encode())
            package.writestr("chrome-win/interactive_ui_tests.exe", b"exclude")
        pins = patch.multiple(chrome, ENGINE_SIZE=snapshot.stat().st_size, ENGINE_SHA256=chrome.sha(snapshot))
        pins.start()
        self.addCleanup(pins.stop)
        archive = self.root / "engine.zip"
        chrome.pack(None, archive, self.loader, runtime=runtime, engine=snapshot)
        return snapshot, runtime, archive

    def test_engine_only_has_its_own_pinned_files(self):
        snapshot, runtime, archive = self.engine_fixture()
        profile = chrome.bundle_inputs(archive)
        self.assertEqual(profile["browser"], "chromium_snapshot")
        self.assertEqual(profile["archive_sha256"], chrome.sha(snapshot))
        self.assertNotEqual(profile["version"], chrome.VERSION)
        with self.assertRaisesRegex(ValueError, "exactly one"):
            chrome.pack(self.arch, self.root / "both.zip", self.loader, runtime=runtime, engine=snapshot)
        with self.assertRaisesRegex(ValueError, "native runtime"):
            chrome.pack(None, self.root / "ref.zip", self.loader, engine=snapshot)
        chrome.install(self.stage, archive)
        self.assertFalse((self.stage / chrome.TARGET).exists())
        engine = self.stage / chrome.ENGINE_TARGET
        self.assertFalse((engine / "interactive_ui_tests.exe").exists())
        for name in chrome.ENGINE_FILES:
            self.assertEqual((engine / name).read_bytes(), name.encode())
            self.assertEqual((engine / name).stat().st_mode & 0o777, 0o444)

    def test_reject_snapshot_substitution_before_staging(self):
        snapshot, runtime, archive = self.engine_fixture()
        corrupt = bytes(snapshot.stat().st_size)
        snapshot.write_bytes(corrupt)
        with self.assertRaisesRegex(ValueError, "pinned"):
            chrome.pack(None, self.root / "bad.zip", self.loader, runtime=runtime, engine=snapshot)
        changed = self.root / "changed.zip"
        with zipfile.ZipFile(archive) as z, zipfile.ZipFile(changed, "x") as out:
            for name in z.namelist():
                out.writestr(name, corrupt if name == chrome.ENGINE else z.read(name))
        with self.assertRaisesRegex(ValueError, "pinned"):
            chrome.install(self.stage, changed)
        self.assertFalse((self.stage / chrome.COMMAND).exists())
        self.assertFalse((self.stage / chrome.ENGINE_TARGET).exists())

    def test_renderers_are_separate_and_never_accept_a_url_or_switch(self):
        for action in ("render", "paint", "engine", "canvas"):
            command = ["/bin/bash", "-c", chrome.LAUNCH, "winchrome", action]
            for arg in ("https://example.invalid/", "file:///tmp/x", "--single-process", "--no-sandbox"):
                with self.subTest(action=action, arg=arg):
                    self.assertEqual(subprocess.run(command + [arg], capture_output=True).returncode, 2)
        for target in (chrome.ENGINE_TARGET, chrome.TARGET):
            (self.root / target).mkdir(parents=True)
            (self.root / target / "chrome.exe").touch()
        loader = self.root / "print-argv"
        loader.write_text("#!/bin/bash\nprintf '%s\\n' \"$@\"\n")
        loader.chmod(0o700)
        shell = self.control_shell(chrome.LAUNCH, loader)
        for target in (chrome.ENGINE_TARGET, chrome.TARGET):
            shell = shell.replace("/" + target, str(self.root / target))
        for action in ("render", "paint", "page", "engine", "canvas"):
            result = subprocess.run(["/bin/bash", "-c", shell, "winchrome", action, "--diagnose"],
                                    env={}, capture_output=True, check=True, text=True)
            args = result.stdout.splitlines()
            diagnostic = action in ("engine", "canvas")
            self.assertEqual("--single-process" in args, diagnostic)
            self.assertEqual("chromium-arm64" in args[0], diagnostic)
            self.assertEqual("windows-arm64" in args[0], not diagnostic)
            self.assertEqual("--dump-dom" in args, action in ("engine", "render", "page"))
            self.assertEqual(sum(arg.startswith("--screenshot=") for arg in args), int(action in ("canvas", "paint")))
            self.assertTrue(args[-1].startswith("data:text/html,"))
            self.assertNotIn("--no-sandbox", args)

    def test_native_wine_is_pinned_and_replaces_no_cached_inodes(self):
        source, archive, staged = self.native_fixture()
        self.assertEqual(chrome.bundle_inputs(archive)["wine_arm64"], chrome.WINE_NATIVE)
        cached = self.root / "cached"
        os.link(staged["ntdll.so"], cached)
        chrome.install(self.stage, archive)
        self.assertEqual(cached.read_bytes(), b"package ntdll.so")
        for name, path in staged.items():
            self.assertEqual(path.read_bytes(), (source / name).read_bytes())
            self.assertEqual(path.stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.stage / chrome.TARGET / "chrome.exe").read_bytes(), b"test")
        app = self.stage / chrome.TARGET
        self.assertEqual((app / chrome.VERSION / "chrome_elf.dll").read_bytes(), b"test")
        self.assertEqual((app / chrome.VERSION / "chrome_elf.dll").stat().st_mode & 0o777, 0o444)
        self.assertFalse((app / "chrome_elf.dll").exists())
        self.assertEqual((app / chrome.VERSION / "chrome.dll").read_bytes(), b"test")

    def test_new_builtin_cannot_replace_an_existing_dll(self):
        _, archive, staged = self.native_fixture()
        for name in chrome.WINE_ADDITIONS:
            with self.subTest(name=name), patch.object(subprocess, "run") as run:
                target = staged[name]
                target.write_bytes(b"other")
                with self.assertRaisesRegex(ValueError, "preexisting Wine library"):
                    chrome.install(self.stage, archive)
                run.assert_not_called()
                self.assertEqual(target.read_bytes(), b"other")
                target.unlink()

    def test_native_library_changes_fail_before_publication_or_extraction(self):
        source, archive, staged = self.native_fixture()
        (source / "ntdll.dll.so").write_bytes(b"changed")
        output = self.root / "unpublished.zip"
        with self.assertRaisesRegex(ValueError, "ARM64 Wine library"):
            chrome.pack(self.arch, output, self.loader, runtime=source)
        self.assertFalse(output.exists())
        for name in ("wineserver64", "ntdll.dll.so"):
            with self.subTest(name=name):
                old = staged[name].read_bytes()
                staged[name].write_bytes(b"another package")
                with patch.object(subprocess, "run") as run, self.assertRaisesRegex(ValueError, "Debian"):
                    chrome.install(self.stage, archive)
                run.assert_not_called()
                staged[name].write_bytes(old)
        for name in chrome.WINE_ORIGINAL:
            self.assertEqual(chrome.sha(staged[name]), chrome.WINE_ORIGINAL[name])

    def test_native_bundle_requires_every_library_and_checks_the_bytes(self):
        _, archive, staged = self.native_fixture()
        for issue in ("absent", "modified", "oversized"):
            changed = self.root / (issue + ".zip")
            with zipfile.ZipFile(archive) as original, zipfile.ZipFile(changed, "x") as output:
                for name in original.namelist():
                    if name == "kernelbase.dll.so" and issue == "absent":
                        continue
                    data = original.read(name)
                    if name == "kernelbase.dll.so":
                        data = b"bad" if issue == "modified" else bytes(chrome.WINE_LIMIT + 1)
                    output.writestr(name, data)
            with self.subTest(issue=issue), patch.object(subprocess, "run") as run:
                with self.assertRaises(ValueError):
                    chrome.install(self.stage, changed)
                run.assert_not_called()
            for name in chrome.WINE_ORIGINAL:
                self.assertEqual(chrome.sha(staged[name]), chrome.WINE_ORIGINAL[name])

    def test_native_runtime_rejects_symlinked_paths(self):
        source, archive, staged = self.native_fixture()
        for item in (source / "ntdll.so", staged["kernel32.dll.so"]):
            with self.subTest(item=item):
                real = item.with_suffix(".real")
                item.rename(real)
                item.symlink_to(real)
                with self.assertRaisesRegex(ValueError, "Wine library"):
                    if item.parent == source:
                        chrome.pack(self.arch, self.root / "never.zip", self.loader, runtime=source)
                    else:
                        chrome.install(self.stage, archive)
                self.assertTrue(item.is_symlink())
                self.assertFalse((self.stage / chrome.COMMAND).exists())

    def test_only_local_commands_and_the_diagnostic_are_executable(self):
        chrome.install(self.stage, self.bundle)
        self.assertEqual((self.stage / chrome.TOOL).read_bytes(), self.probe.read_bytes())
        for name in (chrome.TOOL, chrome.COMMAND, chrome.LOADER):
            self.assertEqual((self.stage / name).stat().st_mode & 0o777, 0o755)
        self.assertEqual((self.stage / chrome.TARGET / "chrome.exe").stat().st_mode & 0o777, 0o444)
        self.assertEqual((self.stage / chrome.BENCH).read_bytes(), chrome.BENCH_SOURCE.read_bytes())
        self.assertEqual((self.stage / chrome.BENCH).stat().st_mode & 0o777, 0o444)
        command = self.stage / chrome.COMMAND
        self.assertNotIn("--no-sandbox", command.read_text())
        self.assertIn("export KAGIROI_WSK_HEADLESS=1", command.read_text())
        self.assertIn("export KAGIROI_WSK_FONTS=1", command.read_text())
        self.assertIn("export WINEDLLOVERRIDES=winepulse.drv=", command.read_text())
        subprocess.run(["/bin/bash", "-n", command], check=True)
        with self.assertRaisesRegex(ValueError, "occupied"):
            chrome.install(self.stage, self.bundle)

    def test_loader_diagnostics_are_opt_in_and_do_not_replace_full_trace(self):
        fragment = chrome.LAUNCH.split("export WINEPREFIX=", 1)[0]
        probe = fragment + 'echo "${WINEDEBUG:-} ${KAGIROI_WINE_TRACE:-}"'
        cmd = ["/bin/bash", "-c", probe, "winchrome", "page"]
        for args, expected in (([], ""), (["--diagnose"], "fixme-all,+wsk"), (["--trace"], "+loaddll,+wsk 1")):
            with self.subTest(args=args):
                result = subprocess.run(cmd + args, env={}, capture_output=True, text=True, check=True)
                self.assertEqual(result.stdout.strip(), expected)

    def test_rejects_extra_or_missing_arguments_before_launch(self):
        cmd = ["/bin/bash", "-c", chrome.LAUNCH, "winchrome"]
        for args in (["wine", "--trace"], ["server", ".."], ["scan", "other"],
                     ["page", "--no-sandbox"], ["test", "--trace", "extra"],
                     ["test", "--diagnose"], ["verify", "--diagnose"], ["perf", "--diagnose"],
                     ["page", "--diagnose", "--trace"],
                     ["verify", "user.exe"], ["perf", "other"], ["bench"], ["bench", ""], ["bench", "mac", "other"]):
            with self.subTest(args=args):
                run = subprocess.run(cmd + args, capture_output=True)
                self.assertEqual(run.returncode, 2, run.stderr)

    def test_no_overwrite_or_implicit_change_of_profile(self):
        with self.assertRaises(FileExistsError):
            chrome.pack(self.arch, self.bundle, self.loader)
        before = self.bundle.read_bytes()
        self.arch.write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError, "pinned"):
            chrome.pack(self.arch, self.bundle, self.loader)
        self.assertEqual(self.bundle.read_bytes(), before)
        guest = runpy.run_path(str(Path(chrome.__file__).with_name("kagiroi_windows_guest.py")))
        win32 = self.root / "old.zip"
        with zipfile.ZipFile(win32, "x") as bundle:
            bundle.writestr("win32", b"test")
        self.assertEqual(guest["bundle_inputs"](win32), guest["runtime_inputs"]())
        self.assertIsNotNone(guest["arm64_profile"](self.bundle))

    def test_stale_probe_or_extra_member_fails_before_writes(self):
        reader = self.probe.read_bytes()
        self.probe.write_bytes(reader + b"changed")
        with self.assertRaisesRegex(ValueError, "stale"):
            chrome.install(self.stage, self.bundle)
        self.probe.write_bytes(reader)
        with zipfile.ZipFile(self.bundle, "a") as output:
            output.writestr("../other", b"data")
        with self.assertRaisesRegex(ValueError, "stale"):
            chrome.install(self.stage, self.bundle)
        self.assertFalse((self.stage / chrome.COMMAND).exists())

    def test_loader_is_pinned_before_compile_and_on_install(self):
        for name in chrome.LOADER_SOURCES:
            (self.root / name).write_bytes(b"wrong")
        with patch.object(subprocess, "run") as invoke, self.assertRaisesRegex(ValueError, "Wine 8.0"):
            chrome.build_loader(self.root, "zig")
        invoke.assert_not_called()
        bad = self.root / "changed.zip"
        with zipfile.ZipFile(bad, "x") as out:
            out.writestr(chrome.ARCHIVE, self.arch.read_bytes())
            out.writestr(chrome.MARKER, chrome.marker())
            out.writestr(chrome.LOADER, b"another launcher")
        with self.assertRaisesRegex(ValueError, "loader mismatch"):
            chrome.install(self.stage, bad)
        self.assertFalse((self.stage / chrome.LOADER).exists())

    def test_tampered_archive_never_reaches_extraction(self):
        bad = self.root / "bad.zip"
        with zipfile.ZipFile(bad, "x") as zip_out:
            zip_out.writestr(chrome.ARCHIVE, bytes(chrome.ARCHIVE_SIZE))
            zip_out.writestr(chrome.MARKER, chrome.marker())
            zip_out.writestr(chrome.LOADER, self.loader)
        with patch.object(subprocess, "run") as invoke, self.assertRaisesRegex(ValueError, "pinned"):
            chrome.install(self.stage, bad)
        invoke.assert_not_called()

    def test_missing_wine_and_symlinked_parent_fail_before_writes(self):
        wine = self.stage / "usr/lib/wine/wineserver64"
        wine.rename(self.root / "moved")
        with self.assertRaisesRegex(ValueError, "Wine"):
            chrome.install(self.stage, self.bundle)
        wine.touch()
        (self.stage / "opt").symlink_to(self.root)
        with self.assertRaisesRegex(ValueError, "symlinked"):
            chrome.install(self.stage, self.bundle)
        self.assertFalse((self.stage / chrome.TOOL).exists())

    def test_combined_profile_is_bound_to_local_console_files(self):
        archive = self.root / "combined.zip"
        group = {"label": "local", "apps": {"read.exe": {"format": "PE32+", "sha256": "a"*64}}}
        staged = []

        def install(stage, label):
            staged.append((stage, label))
            return group

        with patch.object(chrome, "x64_tools", return_value={"inputs": lambda label: group, "install": install}):
            chrome.pack(self.arch, archive, self.loader, "local")
            self.assertEqual(chrome.bundle_inputs(archive)["x64"], group)
            group["apps"]["read.exe"]["sha256"] = "b"*64
            with self.assertRaisesRegex(ValueError, "stale"):
                chrome.install(self.stage, archive)
            self.assertFalse(staged)
            group["apps"]["read.exe"]["sha256"] = "a"*64
            chrome.install(self.stage, archive)
            self.assertEqual(staged, [(self.stage, "local")])

    def test_combined_profile_refuses_conflicting_or_non_windows_applications(self):
        for name, kind in (("Chrome.EXE", "PE32+"), ("tool.exe", "ELF64"), ("only.dll", "DLL")):
            apps = {name: {"format": kind}}
            with patch.object(chrome, "x64_tools", return_value={"inputs": lambda label: {"apps": apps}}):
                with self.assertRaisesRegex(ValueError, "Windows console"):
                    chrome.marker("tools")


if __name__ == "__main__":
    unittest.main()
