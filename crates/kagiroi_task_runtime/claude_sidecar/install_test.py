#!/usr/bin/env python3
"""Checks of install.py (#180) on a fixture checkout, home and server binary.

Hermetic: a temporary git checkout holds a copy of install.py, its own pins (pointing
at fixture host programs) and a host.rs with two `include_str!` assets; nothing here
touches the real install root, npm, the network or a credential. Run it through the
checkout's broker (see docs/ops/runbooks/claude-agent.md, section 8).

The canonical cycle runs it through the runtime's cargo test
`claude::tests::the_installer_writes_a_manifest_only_for_a_verified_placement`
(claude_tests.rs, as it does for sidecar_check.mjs): a bare Python command has no typed
artifact in the cycle. That test expects exactly 9 tests; change it with this file.
"""
import hashlib
import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location("kagiroi_claude_sidecar_install", os.path.join(HERE, "install.py"))
install = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(install)

SIDECAR_DIR = "crates/kagiroi_task_runtime/claude_sidecar"
GIT_ENV = {"PATH": "/usr/bin:/bin", "LANG": "C", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_AUTHOR_NAME": "fixture", "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
           "GIT_COMMITTER_NAME": "fixture", "GIT_COMMITTER_EMAIL": "fixture@example.invalid"}
ASSET_DECLARATIONS = ('const A: &str = include_str!("../web/index.html");\n'
           'const B: &str = include_str!( "../web/task_view.js" );\n'
           '// the same file twice is one asset\n'
           'const C: &str = include_str!("../web/index.html");\n')


def sha(data):
    return hashlib.sha256(data).hexdigest()


def write(path, data, mode=0o644):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as handle:
        handle.write(data)
    os.chmod(path, mode)


def git(root, *args):
    subprocess.run(["/usr/bin/git", "-C", root] + list(args), env=GIT_ENV, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class Fixture:
    """checkout/ (git, committed), home/ (install root and Claude Code), host/ (Node),
    placement/ (server binary)."""

    def __init__(self, base):
        self.base = os.path.realpath(base)
        self.root = os.path.join(self.base, "checkout")
        self.here = os.path.join(self.root, SIDECAR_DIR)
        self.home = os.path.join(self.base, "home")
        self.web = {"apps/codex_app_server/web/index.html": b"<!doctype html><title>workbench</title>\n",
                    "apps/codex_app_server/web/task_view.js": b"export const view = 'fixture';\n"}
        node, library = os.path.join(self.base, "host/bin/node"), os.path.join(self.base, "host/lib/libnode.dylib")
        claude = os.path.join(self.home, ".local/share/claude/versions/9.9.9")
        write(node, b"node fixture", 0o755)
        write(library, b"libnode fixture")
        write(claude, b"claude code fixture", 0o755)
        self.modules = {"@scope/sdk/index.js": b"export {}\n", "zod/index.js": b"export const z = {}\n"}
        self.pins = {
            "schema": "kagiroi.claude_sidecar.pins.v1",
            "sdk": {"name": "@scope/sdk", "version": "0.0.1", "integrity": "sha512-fixture"},
            "zod": {"version": "0.0.2", "integrity": "sha512-zod"},
            "node_modules_tree_sha256": None,
            "claude_code": {"version": "9.9.9", "home_relative_path": ".local/share/claude/versions/9.9.9", "sha256": sha(b"claude code fixture")},
            "node": {"version": "1.2.3", "path": node, "sha256": sha(b"node fixture"),
                     "libraries": [{"path": library, "sha256": sha(b"libnode fixture")}]},
        }
        staging = os.path.join(self.base, "modules")
        for name, data in self.modules.items():
            write(os.path.join(staging, name), data)
        self.pins["node_modules_tree_sha256"] = install.tree_digest(staging)[0]
        sources = {"sidecar.mjs": b"// fixture sidecar\n", "pins.json": json.dumps(self.pins, sort_keys=True).encode(),
                   "package-lock.json": b'{"lockfileVersion": 3}\n', "package.json": b'{"name": "fixture"}\n'}
        for name, data in sources.items():
            write(os.path.join(self.here, name), data)
        shutil.copyfile(os.path.join(HERE, "install.py"), os.path.join(self.here, "install.py"))
        write(os.path.join(self.root, install.WEB_ASSET_SOURCE), ASSET_DECLARATIONS.encode())
        # Test-only source text in the host is never a served workbench asset.
        write(os.path.join(self.root, "apps/codex_app_server/src/host.rs"),
              b'#[path = "web_assets.rs"] mod web_assets;\n'
              b'#[cfg(test)] const CHECK: &str = include_str!("host.rs");\n')
        for name, data in self.web.items():
            write(os.path.join(self.root, name), data)
        write(os.path.join(self.root, ".gitignore"), b"/out/\n")
        git(self.root, "init", "--quiet")
        git(self.root, "add", "--all")
        git(self.root, "commit", "--quiet", "-m", "fixture")
        self.commit = subprocess.run(["/usr/bin/git", "-C", self.root, "rev-parse", "HEAD"], env=GIT_ENV,
                                     stdout=subprocess.PIPE, check=True).stdout.decode().strip()
        self.id = install.install_id(self.here)
        self.install_root = os.path.join(self.home, ".local/share/kagiroi/claude-sidecar")
        self.target = os.path.join(self.install_root, self.id)
        for name, data in sources.items():
            write(os.path.join(self.target, name), data)
        shutil.copytree(staging, os.path.join(self.target, "node_modules"))
        self.server = os.path.join(self.base, "placement/codex_app_server_host")
        self.place(b"".join(self.web.values()) + b"".join(sources.values()))
        self.out = os.path.join(self.base, "placement/manifest.json")

    def place(self, embedded):
        write(self.server, b"\xcf\xfa\xed\xfe fixture server " + embedded + b" end", 0o755)

    def manifest(self):
        return install.deployment_manifest(self.target, self.pins, self.home, self.here, self.server)

    def cli(self, *args):
        """The fixture checkout's own copy of install.py, as an operator runs it."""
        env = {"HOME": self.home, "PATH": "/usr/bin:/bin", "LANG": "C"}
        done = subprocess.run(["/usr/bin/python3", "-I", "-S", os.path.join(self.here, "install.py")] + list(args),
                              env=env, cwd=self.root, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        report = json.loads(done.stdout) if done.stdout.strip().startswith(b"{") else None
        return done.returncode, report, done.stderr.decode("utf-8", "replace")


class InstallTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.f = Fixture(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def test_identity_and_tree_digest_keep_the_runtime_format(self):
        # The runtime (claude.rs) recomputes both; their byte formats must not drift.
        expected = hashlib.sha256(install.ID_DOMAIN)
        for name in install.SOURCE_FILES:
            with open(os.path.join(self.f.here, name), "rb") as handle:
                data = handle.read()
            expected.update(name.encode() + b"\0" + str(len(data)).encode() + b"\0" + data)
        self.assertEqual(self.f.id, expected.hexdigest()[:32])
        tree = os.path.join(self.temp.name, "tree")
        write(os.path.join(tree, "b/two.js"), b"2")
        write(os.path.join(tree, "a.js"), b"1")
        rows = hashlib.sha256()
        for path, content in (("a.js", b"1"), ("b/two.js", b"2")):
            rows.update(path.encode() + b"\0-\0" + sha(content).encode() + b"\n")
        self.assertEqual(install.tree_digest(tree), (rows.hexdigest(), 2))
        os.symlink("/etc/hosts", os.path.join(tree, "link"))
        with self.assertRaises(SystemExit) as raised:
            install.tree_digest(tree)
        self.assertEqual(str(raised.exception), "tree_entry_not_regular:link")

    def test_the_manifest_binds_source_server_assets_sidecar_and_host(self):
        manifest, problems = self.f.manifest()
        self.assertEqual(problems, [])
        self.assertEqual(manifest["schema"], "kagiroi.claude_agent.deployment_manifest.v1")
        self.assertEqual((manifest["acceptance_eligible"], manifest["release_proof"], manifest["role"]), (False, False, "diagnostic"))
        self.assertEqual(manifest["source"], {"commit": self.f.commit, "tree_clean": True})
        with open(self.f.server, "rb") as handle:
            binary = handle.read()
        self.assertEqual(manifest["server"], {"path": self.f.server, "sha256": sha(binary), "bytes": len(binary)})
        self.assertEqual([(row["path"], row["sha256"], row["embedded_in_server"]) for row in manifest["web_assets"]],
                         [(name, sha(data), True) for name, data in self.f.web.items()])
        sidecar = manifest["sidecar"]
        self.assertEqual(sidecar["id"], self.f.id)
        self.assertEqual(sidecar["path"], "~/.local/share/kagiroi/claude-sidecar/" + self.f.id)
        self.assertEqual([row["name"] for row in sidecar["source_files"]], list(install.SOURCE_FILES))
        self.assertTrue(all(row["embedded_in_server"] for row in sidecar["source_files"]))
        self.assertEqual(sidecar["node_modules_tree_sha256"], self.f.pins["node_modules_tree_sha256"])
        self.assertEqual(sidecar["dependency_files"], len(self.f.modules))
        self.assertEqual(sidecar["sdk"], self.f.pins["sdk"])
        self.assertEqual(sidecar["zod"], self.f.pins["zod"])
        self.assertEqual([(row["role"], row["version"], row["sha256"], row["outcome"]) for row in manifest["host_programs"]],
                         [("node", "1.2.3", self.f.pins["node"]["sha256"], "match"),
                          ("node_library", None, self.f.pins["node"]["libraries"][0]["sha256"], "match"),
                          ("claude_code", "9.9.9", self.f.pins["claude_code"]["sha256"], "match")])
        self.assertEqual(manifest["host_programs"][2]["path"], "~/.local/share/claude/versions/9.9.9")

    def test_the_cli_writes_one_new_manifest_and_never_replaces_it(self):
        code, report, _ = self.f.cli("--manifest-out", self.f.out, "--server-binary", self.f.server)
        self.assertEqual((code, report["outcome"], report["problems"]), (0, "manifest_written", []))
        with open(self.f.out, "rb") as handle:
            written = handle.read()
        self.assertEqual(report["manifest_file"]["sha256"], sha(written))
        self.assertEqual(json.loads(written), report["manifest"])
        self.assertEqual(json.loads(written)["source"]["commit"], self.f.commit)
        self.assertEqual(oct(os.stat(self.f.out).st_mode & 0o777), oct(0o644))
        # A second placement step with the same output path changes nothing.
        code, report, _ = self.f.cli("--manifest-out", self.f.out, "--server-binary", self.f.server)
        self.assertEqual((code, report["outcome"], report["problems"]), (1, "invalid", ["manifest_exists"]))
        with open(self.f.out, "rb") as handle:
            self.assertEqual(handle.read(), written)
        self.assertEqual(sorted(os.listdir(os.path.dirname(self.f.out))), ["codex_app_server_host", "manifest.json"])

    def test_a_binary_without_a_compiled_in_file_gets_no_manifest(self):
        self.f.place(self.f.web["apps/codex_app_server/web/index.html"])
        code, report, _ = self.f.cli("--manifest-out", self.f.out, "--server-binary", self.f.server)
        self.assertEqual(code, 1)
        self.assertIn("web_asset_not_embedded:apps/codex_app_server/web/task_view.js", report["problems"])
        self.assertIn("sidecar_source_not_embedded:sidecar.mjs", report["problems"])
        self.assertNotIn("web_asset_not_embedded:apps/codex_app_server/web/index.html", report["problems"])
        self.assertIsNone(report["manifest_file"])
        self.assertFalse(os.path.exists(self.f.out))

    def test_a_checkout_that_is_not_its_commit_gets_no_manifest(self):
        view = "apps/codex_app_server/web/task_view.js"
        write(os.path.join(self.f.root, view), b"changed\n")
        self.assertIn("source_tree_dirty", self.f.manifest()[1])
        write(os.path.join(self.f.root, view), self.f.web[view])
        self.assertEqual(self.f.manifest()[1], [])
        write(os.path.join(self.f.root, "untracked.txt"), b"x\n")
        self.assertIn("source_tree_dirty", self.f.manifest()[1])
        os.unlink(os.path.join(self.f.root, "untracked.txt"))
        write(os.path.join(self.f.root, "out/ignored.txt"), b"x\n")
        self.assertEqual(self.f.manifest()[1], [])

    def test_a_missing_or_changed_installation_gets_no_manifest(self):
        aside = self.f.target + ".aside"
        os.rename(self.f.target, aside)
        code, report, _ = self.f.cli("--manifest-out", self.f.out, "--server-binary", self.f.server)
        self.assertEqual(code, 1)
        for problem in ["source_missing:sidecar.mjs", "source_missing:pins.json", "dependency_tree_missing"]:
            self.assertIn(problem, report["problems"])
        self.assertFalse(os.path.exists(self.f.out))
        # --check says the same, and installs nothing.
        code, report, _ = self.f.cli("--check")
        self.assertEqual((code, report["outcome"]), (1, "invalid"))
        self.assertFalse(os.path.exists(self.f.target))
        os.rename(aside, self.f.target)
        write(os.path.join(self.f.target, "node_modules/zod/extra.js"), b"x")
        self.assertIn("dependency_tree_differs", self.f.manifest()[1])
        os.unlink(os.path.join(self.f.target, "node_modules/zod/extra.js"))
        write(self.f.pins["node"]["path"], b"another node", 0o755)
        self.assertIn("host_node_sha256_mismatch", self.f.manifest()[1])

    def test_the_server_binary_must_be_a_placed_regular_file(self):
        link = self.f.server + ".link"
        os.symlink(self.f.server, link)
        self.f.server, real = link, self.f.server
        self.assertIn("server_binary_not_regular", self.f.manifest()[1])
        self.f.server = real
        os.chmod(real, 0o775)
        self.assertIn("server_binary_identity_invalid", self.f.manifest()[1])
        os.chmod(real, 0o644)
        self.assertIn("server_binary_not_executable", self.f.manifest()[1])
        os.unlink(real)
        self.assertIn("server_binary_missing", self.f.manifest()[1])

    def test_an_asset_path_outside_the_checkout_is_refused(self):
        write(os.path.join(self.f.root, install.WEB_ASSET_SOURCE), b'const X: &str = include_str!("../../../../etc/hosts");\n')
        problems = self.f.manifest()[1]
        self.assertIn("web_asset_path_invalid:../../../../etc/hosts", problems)
        write(os.path.join(self.f.root, install.WEB_ASSET_SOURCE), b"// nothing compiled in\n")
        self.assertIn("web_assets_not_found", self.f.manifest()[1])

    def test_the_manifest_options_go_together_and_only_verify(self):
        for args in (["--manifest-out", self.f.out], ["--server-binary", self.f.server],
                     ["--manifest-out", self.f.out, "--server-binary", self.f.server, "--fetch"],
                     ["--manifest-out", self.f.out, "--server-binary", self.f.server, "--digest"]):
            code, report, stderr = self.f.cli(*args)
            self.assertEqual((code, report), (2, None), args)
            self.assertIn("--manifest-out", stderr)
        self.assertFalse(os.path.exists(self.f.out))


if __name__ == "__main__":
    unittest.main(verbosity=2)
