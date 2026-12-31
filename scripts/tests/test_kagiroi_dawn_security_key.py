"""Behavioral checks for Dawn's host FIDO report policy and launcher."""
import contextlib
import io
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
import kagiroi_dawn_security_key as launcher


class DawnSecurityKey(unittest.TestCase):
    def test_resume_uses_an_existing_disk_and_never_prepares_a_login(self):
        base = ["--vendor", "1", "--product", "2", "--desktop-disk", "disk",
                "--codex-native-package", "package"]
        with mock.patch.object(platform, "system", return_value="Darwin"):
            self.assertFalse(launcher.parse_args(base).resume_terminal)
            self.assertFalse(launcher.parse_args(base + ["--resume-terminal"]).dawn_codex_workspace)
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                launcher.parse_args(base + ["--dawn-codex-workspace"])
            self.assertTrue(launcher.parse_args(base + [
                "--resume-terminal", "--dawn-codex-workspace"]).dawn_codex_workspace)
            self.assertTrue(launcher.parse_args(base + ["--resume-terminal"]).resume_terminal)
            for option in ("--probe", "--probe-guest", "--prepare-login"):
                with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                    launcher.parse_args(base + ["--resume-terminal", option])
            with mock.patch.object(sys, "argv", ["launch", *base, "--resume-terminal"]), \
                    mock.patch.object(launcher.shutil, "which", return_value="qemu"), \
                    mock.patch.object(launcher, "package_argument", return_value="package"), \
                    mock.patch.object(launcher, "owner_disk", side_effect=FileNotFoundError) as disk:
                with self.assertRaises(FileNotFoundError):
                    launcher.main()
                disk.assert_called_once_with(Path("disk").absolute(), may_create=False)

    def test_preparation_checks_the_authority_and_visible_form(self):
        self.assertTrue(launcher.prompt_and_form("© auth.openai.com/log-in","email address continue"))
        self.assertTrue(launcher.prompt_and_form("https://auth.openai.com/", "メールアドレス 続ける"))
        for url in ("https://elsewhere.test/auth.openai.com/", "auth.openai.com.attacker.test/",
                    "https://elsewhere.test@auth.openai.com/", "http://auth.openai.com/"):
            self.assertFalse(launcher.prompt_and_form(url, "email continue"))
        self.assertFalse(launcher.prompt_and_form("auth.openai.com/log-in", "loading"))

    def test_the_default_display_keeps_the_fixed_regions_and_command(self):
        regions = []
        def read_text(pixels, region, mode):
            regions.append((region, mode))
            return "auth.openai.com/log-in" if len(regions) == 1 else "email address continue"
        def read_words(pixels):
            self.fail("the default display reads its fixed regions")
        self.assertTrue(launcher.official_form_visible(b"", read_text, (1280, 720), read_words))
        self.assertEqual(regions, [("crop=480:50:205:84", 11), ("crop=848:521:64:149", 11)])
        base = ["--vendor", "1", "--product", "2", "--desktop-disk", "disk", "--codex-native-package", "package"]
        with mock.patch.object(platform, "system", return_value="Darwin"):
            self.assertEqual(launcher.parse_args(base).res, (1280, 720))
            self.assertEqual(launcher.parse_args(base + ["--res", "1920x1080"]).res, (1920, 1080))
            for text in ("1920", "1920x", "x1080", "1920x1080x1", "-1x5", "100x100", "１９２０x1080", "123456x1080"):
                with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit, msg=text):
                    launcher.parse_args(base + ["--res", text])

    def test_a_browser_that_stands_elsewhere_on_the_default_display_is_looked_for(self):
        form = [("auth.openai.com/log-in", 420, 60, 640, 76, 1, True),
                ("email", 500, 300, 560, 316, 2, True), ("continue", 500, 360, 580, 376, 3, True)]
        def elsewhere(pixels, region, mode):
            return "nothing of it"
        self.assertTrue(launcher.official_form_visible(b"", elsewhere, (1280, 720), lambda _: form))
        self.assertFalse(launcher.official_form_visible(b"", elsewhere, (1280, 720), lambda _: form[1:]))
        self.assertFalse(launcher.official_form_visible(b"", elsewhere))

    def test_the_home_is_known_by_its_sky_and_by_nothing_moving(self):
        def picture(colour):
            return b"P6\n320 200\n255\n" + b"".join(bytes(colour(at)) for at in range(320 * 200))
        sky = picture(lambda at: (at // 320, at // 640, 255 - at // 320))
        moved = sky[:-3] + b"\0\0\0"
        firmware = picture(lambda at: (0, 0, 0) if at % 7 else (255, 255, 255))
        self.assertTrue(launcher.home_rests([sky, sky, sky]))
        self.assertFalse(launcher.home_rests([sky, sky]))
        self.assertFalse(launcher.home_rests([sky, sky, moved]))
        self.assertFalse(launcher.home_rests([moved, sky, sky]))
        self.assertFalse(launcher.home_rests([firmware] * 3))

    def test_another_display_finds_the_address_bar_wherever_the_browser_stands(self):
        def word(text, left, top, line, light=True):
            return (text, left, top, left + 9 * len(text), top + 16, line, light)
        # The browser of a 1920x1080 desktop: address bar at (482, 92), form below.
        page = [word("auth.openai.com/log-in", 482, 92, "bar"),
                word("welcome", 690, 280, "a"), word("back", 800, 280, "a"),
                word("email", 642, 336, "b"), word("address", 690, 336, "b"),
                word("continue", 757, 437, "c")]
        # The terminal behind it printed the same URL on a dark ground.
        terminal = [word("https://auth.openai.com/oauth/authorize?x", 141, 214, "t", light=False)]
        def read_text(pixels, region, mode):
            self.fail("another display has no fixed region")
        visible = lambda words: launcher.official_form_visible(b"", read_text, (1920, 1080), lambda p: words)
        self.assertTrue(visible(page + terminal))
        self.assertTrue(launcher.official_form_found(page))
        moved = [(t, l + 300, y + 40, r + 300, b + 40, line, light) for t, l, y, r, b, line, light in page]
        self.assertTrue(visible(moved + terminal))
        # Only the terminal names the host: a form elsewhere does not count.
        other = [word("elsewhere.test/log-in", 482, 92, "bar")] + page[1:]
        self.assertFalse(visible(other + terminal))
        self.assertFalse(visible(other + [word("https://auth.openai.com/", 141, 214, "t", light=False)]))
        # The form must stand under the address bar, not beside or far below it.
        self.assertFalse(visible([page[0]] + [(t, l + 900, y, r + 900, b, line, light)
                                              for t, l, y, r, b, line, light in page[1:]]))
        self.assertFalse(visible([page[0]] + [(t, l, y + 700, r, b + 700, line, light)
                                              for t, l, y, r, b, line, light in page[1:]]))
        self.assertFalse(visible([page[0], page[5]]))
        self.assertFalse(visible([]))
        # An address that only contains the host later in its line is refused.
        self.assertFalse(visible([word("evil.test/", 400, 92, "bar")] + page))

    def test_another_display_is_passed_to_the_guest_and_awaited_in_the_frame_header(self):
        for options, size in [([], (1280, 720)), (["--res", "1920x1080"], (1920, 1080))]:
            with self.subTest(options=options):
                self.check_guest_size(options, size)

    def check_guest_size(self, options, size):
        args = ["launcher", "--vendor", "1", "--product", "2", "--desktop-disk", "disk",
                "--codex-native-package", "package", *options, "--prepare-login"]
        seen = {}
        def prepare(command, folder, port, timeout, size):
            seen.update(command=command, size=size)
            raise RuntimeError("stop before the guest")
        class Relay:
            def poll(self): return None
            def terminate(self): pass
            def wait(self, timeout=None): return 0
        def popen(command, **kwargs):
            Path(command[2]).touch()
            return Relay()
        with mock.patch.object(sys, "argv", args), mock.patch.object(platform, "system", return_value="Darwin"), \
                mock.patch.object(launcher.shutil, "which", return_value="/usr/bin/true"), \
                mock.patch.object(launcher, "package_argument", return_value="package"), \
                mock.patch.object(launcher, "owner_disk", return_value=(Path("disk"), None)), \
                mock.patch.object(launcher, "build_host"), \
                mock.patch.object(launcher.subprocess, "Popen", side_effect=popen), \
                mock.patch.object(Path, "is_socket", return_value=True), \
                mock.patch.object(launcher, "prepare_guest_login", side_effect=prepare), \
                self.assertRaisesRegex(RuntimeError, "stop before the guest"):
            launcher.main()
        self.assertEqual(seen["size"], size)
        at = seen["command"].index("--res")
        self.assertEqual(seen["command"][at + 1], "%dx%d" % size)
        self.assertLess(seen["command"].index("run"), at)

    def test_owner_disk_is_unchanged_and_rejects_shared_or_replaced_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / 'user'; p = d / 'guest.img'
            self.assertEqual(launcher.owner_disk(p, may_create=True), (p.resolve(), None))
            p.write_bytes(b'neutral disk'); p.chmod(0o600)
            disk, identity = launcher.owner_disk(p, may_create=False)
            self.assertEqual(identity, (p.stat().st_dev, p.stat().st_ino))
            self.assertEqual(disk.read_bytes(), b'neutral disk')
            p.chmod(0o640)
            with self.assertRaises(ValueError): launcher.owner_disk(p, may_create=False)
            p.chmod(0o600); symlink = d / 'alias'; symlink.symlink_to(p)
            with self.assertRaises(ValueError): launcher.owner_disk(symlink, may_create=False)
            os.link(p, d / 'hardlink')
            with self.assertRaises(ValueError): launcher.owner_disk(p, may_create=False)
            d.chmod(0o777)
            with self.assertRaises(ValueError): launcher.owner_disk(d / 'new.img', may_create=True)

    def test_only_a_forwarded_response_and_matching_qemu_port_are_recorded(self):
        with tempfile.TemporaryDirectory() as directory:
            port = Path(directory) / "port"
            log = Path(directory) / "relay"
            metadata = Path(directory) / "metadata"
            log.write_bytes(b"physical_key_answered_guest_init_and_getinfo\n")
            metadata.write_text(json.dumps(dict(boot_id="older", qemu_args=[])))
            report = launcher.session_observation(port, log, 7, metadata)
            self.assertIsNone(report["boot_id"])
            self.assertFalse(report["physical_assertion_response_forwarded"])
            log.write_bytes(b"physical_assertion_success_response_forwarded\n")
            metadata.write_text(json.dumps(dict(boot_id="boot-A", unused="neutral-fixture",
                                                qemu_args=[f"socket,id=dawnfidolink,path={port}"])))
            report = launcher.session_observation(port, log, 0, metadata)
            self.assertEqual(report, dict(schema="kagiroi.dawn.physical_key_session.v1",
                                          role="diagnostic_fallback", acceptance_eligible=False,
                                          release_proof=False, boot_id="boot-A", qemu_exit=0,
                                          physical_assertion_response_forwarded=True))

    def test_report_policy_accepts_and_rejects_the_fixture_reports(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "policy-test"
            subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG",
                            launcher.HOST / "report_policy.c", launcher.HOST / "report_policy_test.c",
                            "-o", binary], check=True)
            subprocess.run([binary], check=True)

    def test_probe_preserves_selected_ids_and_helper_exit_status(self):
        args = ["launcher", "--probe", "--vendor", "4660", "--product", "0x78", "--location", "5"]
        with mock.patch.object(sys, "argv", args), mock.patch.object(platform, "system", return_value="Darwin"), \
                mock.patch.object(launcher, "build_host") as build, \
                mock.patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 7)) as run:
            self.assertEqual(launcher.main(), 7)
        binary, = build.call_args.args
        run.assert_called_once_with([binary, "--probe", "0x1234", "0x78", "0x5"])
        args[3] = "65536"
        with mock.patch.object(sys, "argv", args), mock.patch.object(platform, "system", return_value="Darwin"), \
                mock.patch.object(launcher, "build_host") as build, contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit) as rejected:
            launcher.main()
        self.assertEqual(rejected.exception.code, 2)
        build.assert_not_called()

    if sys.platform == "darwin":
        def test_macos_host_relay_links_with_its_production_frameworks(self):
            with tempfile.TemporaryDirectory() as directory:
                binary = Path(directory) / "host"
                launcher.build_host(binary)
                self.assertTrue(binary.is_file())


if __name__ == "__main__":
    unittest.main()
