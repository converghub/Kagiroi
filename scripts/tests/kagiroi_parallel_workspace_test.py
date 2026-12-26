#!/usr/bin/env python3
"""Real Git/filesystem regressions for independent parallel workspaces."""

import importlib.util
import hashlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re as re_module
import stat
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "kagiroi_parallel_workspace.py"
SPEC = importlib.util.spec_from_file_location("parallel_workspace", SCRIPT)
WORKSPACE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WORKSPACE)
WorkspaceError = WORKSPACE.WorkspaceError


def cargo_dep_info(files, env=(), checksum=False):
    """Cargo's binary dep-info (fingerprint/dep_info.rs, format version 1)."""
    def blob(value):
        return len(value).to_bytes(4, "little") + value
    data = bytearray(WORKSPACE.CARGO_DEP_INFO_HEADER + len(files).to_bytes(4, "little"))
    for kind, path in files:
        data += bytes([kind]) + blob(path)
        data += (b"\x01" + (7).to_bytes(8, "little") + blob(b"sha256=00") if checksum else b"\x00")
    data += len(env).to_bytes(4, "little")
    for key, value in env:
        data += blob(key) + (b"\x00" if value is None else b"\x01" + blob(value))
    return bytes(data)


def setUpModule():
    """Read the host's real mount table once: every path check asks for it
    again (over 2,000 processes a run), and no test here changes it."""
    run, answers = subprocess.run, {}

    def once(argv, *args, **kwargs):
        if argv != ["/sbin/mount"]:
            return run(argv, *args, **kwargs)
        if "mount" not in answers:
            answers["mount"] = run(argv, *args, **kwargs)
        return answers["mount"]

    patcher = mock.patch.object(subprocess, "run", once)
    patcher.start()
    unittest.addModuleCleanup(patcher.stop)
    # One committed source repository; every case starts from its own copy.
    global SOURCE_TEMPLATE, SOURCE_COMMIT
    template = tempfile.TemporaryDirectory(prefix="kagiroi-parallel-workspace-template-")
    unittest.addModuleCleanup(template.cleanup)
    SOURCE_TEMPLATE = source = Path(template.name).resolve() / "source"
    source.mkdir()
    WORKSPACE.git(source, "init", "--quiet", "--template=")
    with (source / ".git/config").open("a") as config:
        config.write("[user]\n\tname = Workspace Fixture\n\temail = fixture@example.invalid\n")
    (source / "tracked.txt").write_text("committed source\n")
    (source / ".gitignore").write_text("/out/\n/dist/\n/.agents/\n.env\n")
    WORKSPACE.git(source, "add", "tracked.txt", ".gitignore")
    WORKSPACE.git(source, "commit", "--quiet", "-m", "fixture")
    SOURCE_COMMIT = WORKSPACE.git(source, "rev-parse", "HEAD")


class ParallelWorkspaceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="kagiroi-parallel-workspace-test-")
        self.root = Path(self.temporary.name).resolve()
        self.source = self.root / "source"
        shutil.copytree(SOURCE_TEMPLATE, self.source)
        WORKSPACE.git(self.source, "update-index", "--refresh")  # The copy has its own inodes.
        self.base = SOURCE_COMMIT
        self.lanes = self.root / "parallel"
        # Keep fixtures independent of the filesystem running the tests.
        space = mock.patch.object(WORKSPACE, "_available_bytes", return_value=1 << 40)
        self.space = space.start()
        self.addCleanup(space.stop)

    def tearDown(self):
        self.temporary.cleanup()

    def create(self, name, **options):
        options.setdefault("owner", "fixture-owner")
        options.setdefault("ttl_hours", 24)
        return WORKSPACE.create_workspace(self.source, self.lanes, name, **options)

    def configure_storage(self, supported=True, kinds=None, helper=None):
        spec = importlib.util.spec_from_file_location(
            "storage_policy_fixture", SCRIPT.with_name("kagiroi_storage_lifecycle.py"))
        lifecycle = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(lifecycle)
        if supported:
            path = self.source / "scripts/kagiroi_storage_lifecycle.py"
            path.parent.mkdir()
            path.write_text(helper if helper is not None else (
                "AUTO_SCHEMA = %r\nREVERSIBLE_KINDS = %r\nAUTO_KINDS_RULE = %r\n" % (
                    lifecycle.AUTO_SCHEMA, lifecycle.REVERSIBLE_KINDS, lifecycle.AUTO_KINDS_RULE)))
            WORKSPACE.git(self.source, "add", str(path))
            WORKSPACE.git(self.source, "commit", "--quiet", "-m", "storage schema fixture")
        lifecycle.enable_auto(self.source,
                              {"hot_days": 3, "hot_sessions": 3, "cargo_stale_days": 7,
                               "workspace_idle_days": 7}, self.lanes, [], 1800, 15, 120,
                              64 * 1024 ** 3, kinds)
        return lifecycle

    def test_cross_volume_lane_cannot_evict_caches_on_the_origin_volume(self):
        # A lane keeps exactly the kinds its source opted into.
        kinds = ["review_bulk_compress", "run_bulk_compress", "cargo_stale_variant", "workspace_cargo_drop"]
        lifecycle = self.configure_storage(kinds=kinds)
        record = self.create("other-disk")
        lane = Path(record["workspace"])
        config = lane / lifecycle.AUTO_DIR / "auto.json"
        self.assertEqual((json.loads(config.read_text())["kinds"], record["storage_maintenance"]["kinds"]),
                         (kinds, kinds))
        config.unlink()
        snapshot = WORKSPACE.storage_policy_snapshot(self.source)
        original = Path.stat

        def other_device(path, *args, **kwargs):
            st = original(path, *args, **kwargs)
            if path == lane:
                return os.stat_result((st.st_mode, st.st_ino, st.st_dev + 1, *st[3:]))
            return st

        with mock.patch.object(Path, "stat", other_device):
            result = WORKSPACE.apply_storage_policy(snapshot, lane)
        self.assertEqual(result, {"inherited": False, "reason": "storage_root_on_another_volume"})
        self.assertFalse(config.exists())

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone test")
    def test_vm_seed_copies_missing_inputs_but_never_the_runner_or_its_receipt(self):
        lane = Path(self.create("vm-seed")["workspace"])
        roots = WORKSPACE.VM_SEED_DIRECTORIES
        for relative in roots:
            source = self.source / relative
            source.mkdir(parents=True)
            (source / "data").write_bytes(b"input")
        runner = Path("out/swiftpm/containerization-controller-v1/out/Products/Debug")
        (self.source / runner).mkdir(parents=True)
        (self.source / runner / "runner").write_bytes(b"foreign executable")
        self.assertEqual(WORKSPACE.seed_boundary_vm_inputs(lane), list(roots))
        self.assertFalse((lane / runner).exists())
        (lane / roots[0] / "data").write_bytes(b"changed")
        self.assertEqual((self.source / roots[0] / "data").read_bytes(), b"input")
        self.assertEqual(WORKSPACE.seed_boundary_vm_inputs(lane), [])

    def test_retired_import_cannot_be_reused_or_reclaimed_as_a_normal_lane(self):
        import runpy
        module = runpy.run_path(str(SCRIPT.with_name("kagiroi_dev_cycle.py")))
        record = self.create("retired")
        lane = Path(record["workspace"])
        manifest = lane / WORKSPACE.MANIFEST
        old = json.loads(manifest.read_bytes())
        old["task_bootstrap"] = {}
        manifest.write_text(json.dumps(old))
        lease = (lane / WORKSPACE.LEASE).read_bytes()
        root = WORKSPACE.VM_SEED_DIRECTORIES[0]
        (self.source / root).mkdir(parents=True)
        (self.source / root / "input").write_bytes(b"no seeding")
        self.assertEqual(WORKSPACE.seed_boundary_vm_inputs(lane), [])
        self.assertFalse((lane / root).exists())
        self.assertIsNone(WORKSPACE.storage_lifecycle().lane_manifest(lane))
        with self.assertRaisesRegex(WorkspaceError, "workspace_retired_task_lane"):
            WORKSPACE.update_lease(self.lanes, "retired", record["owner"], "release")
        with self.assertRaisesRegex(ValueError, "所有者"):
            with module["prepared_verifier"](self.source, lane, record["owner"], self.base):
                self.fail("retired verifier admitted")
        self.assertEqual((lane / WORKSPACE.LEASE).read_bytes(), lease)

    def test_release_archives_only_clean_integrated_work_outside_the_active_pool(self):
        record = self.create("done")
        lane = Path(record["workspace"])
        owner = record["owner"]
        with self.assertRaises(WORKSPACE.WorkspaceError):
            WORKSPACE.archive_released_workspace(self.source, self.lanes, "done", owner)
        WORKSPACE.update_lease(self.lanes, "done", owner, "release")
        (lane / "owner-notes").write_text("keep my work")
        kept = WORKSPACE.archive_released_workspace(self.source, self.lanes, "done", owner)
        self.assertEqual(kept["state"], "kept")
        (lane / "owner-notes").unlink()
        moved = WORKSPACE.archive_released_workspace(self.source, self.lanes, "done", owner)
        self.assertEqual(moved["state"], "archived")
        self.assertFalse(lane.exists())
        self.assertEqual(WORKSPACE.git(Path(moved["path"]), "rev-parse", "HEAD"), self.base)

    def test_persistent_verifier_checks_the_selected_commit_and_preserves_edits(self):
        import runpy
        module = runpy.run_path(str(Path(WORKSPACE.__file__).parent / "kagiroi_dev_cycle.py"))
        record = self.create("verifier")
        lane = Path(record["workspace"])
        entry = lane / "out/broker/bin/kagiroi-broker"
        entry.parent.mkdir(parents=True)
        entry.write_text("#!/bin/sh\nexit 0\n")
        entry.chmod(0o700)
        (self.source / "tracked.txt").write_text("next source")
        WORKSPACE.git(self.source, "commit", "-am", "next candidate")
        head = WORKSPACE.git(self.source, "rev-parse", "HEAD")
        hold = lane / WORKSPACE.storage_lifecycle().OUTPUT_HOLD
        with self.assertRaisesRegex(ValueError, "所有者"):
            with module["prepared_verifier"](self.source, lane, "other", self.base):
                self.fail("wrong owner entered the lane")
        self.assertFalse(hold.exists())
        with module["prepared_verifier"](self.source, lane, record["owner"], self.base) as (checked, tip, base):
            self.assertEqual((checked, tip, base), (lane, head, self.base))
            self.assertEqual(WORKSPACE.git(lane, "rev-parse", "HEAD"), head)
        # The lane keeps its outputs between merges: it tells the storage lifecycle so.
        self.assertTrue(hold.is_file())
        (lane / "tracked.txt").write_text("keep verifier edit")
        with self.assertRaisesRegex(ValueError, "clean checkout"):
            with module["prepared_verifier"](self.source, lane, record["owner"], self.base):
                self.fail("dirty verifier accepted")
        self.assertEqual((lane / "tracked.txt").read_text(), "keep verifier edit")

    def test_import_linked_worktree_commit_preserves_foreign_broker_state(self):
        linked = self.source.parent / "linked"
        WORKSPACE.git(self.source, "worktree", "add", "-b", "feature", str(linked))
        (linked / "tracked.txt").write_text("feature commit")
        with self.assertRaisesRegex(WORKSPACE.WorkspaceError, "未コミット"):
            self.create("dirty", from_worktree=linked)
        WORKSPACE.git(linked, "commit", "-am", "feature")
        active = self.source / ".git/kagiroi/build-broker/active.json"
        active.parent.mkdir(parents=True)
        active.write_bytes(b"unfinished")
        lane = Path(self.create("feature-proof", from_worktree=linked)["workspace"])
        self.assertEqual(WORKSPACE.git(lane, "rev-parse", "HEAD"), WORKSPACE.git(linked, "rev-parse", "HEAD"))
        self.assertEqual((lane / "tracked.txt").read_text(), "feature commit")
        self.assertFalse((lane / ".git/kagiroi/build-broker/active.json").exists())
        self.assertEqual(active.read_bytes(), b"unfinished")

    def test_a_name_has_one_owner_and_status_refuses_a_lane_that_shares_state(self):
        def create_once(_):
            try:
                return self.create("worker-a")["complete"]
            except WORKSPACE.WorkspaceError as error:
                return str(error)
        with ThreadPoolExecutor(max_workers=2) as executor:
            outcomes = list(executor.map(create_once, range(2)))
        self.assertCountEqual(outcomes, [True, "workspace_already_exists"])
        self.assertEqual(WORKSPACE.workspace_status(self.lanes, "worker-a")["current_commit"], self.base)
        lane = self.lanes / "worker-a"

        def refused(reason):
            with self.assertRaisesRegex(WORKSPACE.WorkspaceError, reason):
                WORKSPACE.workspace_status(self.lanes, "worker-a")
        alternates = lane / ".git/objects/info/alternates"
        alternates.write_text(str(self.source / ".git/objects"))
        refused("shared_git_objects_forbidden")
        alternates.unlink()
        (lane / "out").symlink_to(self.source, target_is_directory=True)
        refused("symlink_path_forbidden")
        (lane / "out").unlink()
        WORKSPACE.git(lane, "config", "core.worktree", str(self.source))
        refused("workspace_git_root_changed")
        WORKSPACE.git(self.source, "config", "--file", str(lane / ".git/config"), "--unset", "core.worktree")
        manifest = lane / WORKSPACE.MANIFEST
        value = json.loads(manifest.read_text())
        value["acceptance_eligible"] = True
        manifest.write_text(json.dumps(value))
        refused("workspace_manifest_invalid")

    def test_dirty_tracked_untracked_secrets_and_broker_state_are_not_copied(self):
        (self.source / "tracked.txt").write_text("other agent WIP\n")
        (self.source / "untracked.txt").write_text("uncommitted\n")
        (self.source / ".env").write_text("fixture secret\n")
        (self.source / ".agents").mkdir()
        (self.source / ".agents/memory").write_text("private continuity\n")
        state = self.source / ".git/kagiroi/build-broker"
        state.mkdir(parents=True)
        (state / "active.json").write_text("other agent active lease\n")
        before = WORKSPACE.git(self.source, "status", "--porcelain")
        with mock.patch.dict(os.environ, {"GIT_DIR": str(self.root / "wrong"),
                                         "GIT_WORK_TREE": str(self.root / "wrong-tree")}):
            record = self.create("worker-a")
        lane = Path(record["workspace"])
        self.assertEqual((record["source_repository"], record["source_commit"]), (str(self.source), self.base))
        self.assertFalse((self.root / "wrong").exists())
        self.assertEqual(WORKSPACE.git(lane, "rev-parse", "HEAD"), self.base)
        self.assertEqual(WORKSPACE.git(lane, "remote"), "")
        self.assertFalse((lane / ".git/objects/info/alternates").exists())
        self.assertEqual(WORKSPACE.git(lane, "worktree", "list", "--porcelain").count("worktree "), 1)
        self.assertEqual(Path(record["git_common_directory"]), lane / ".git")
        self.assertFalse(record["acceptance_eligible"] or record["release_proof"] or record["direct_merge"])
        self.assertEqual(os.stat(lane / WORKSPACE.MANIFEST).st_mode & 0o777, 0o600)
        self.assertTrue(record["source_dirty_at_creation"])
        self.assertFalse(record["source_working_tree_copied"])
        self.assertEqual((lane / "tracked.txt").read_text(), "committed source\n")
        for relative in ("untracked.txt", ".env", ".agents", ".git/kagiroi/build-broker/active.json"):
            self.assertFalse((lane / relative).exists())
        self.assertEqual(WORKSPACE.git(self.source, "status", "--porcelain"), before)
        self.assertEqual((state / "active.json").read_text(), "other agent active lease\n")

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone")
    def test_clean_source_files_become_checked_independent_clones(self):
        (self.source / "bin").mkdir()
        (self.source / "bin/run.sh").write_text("#!/bin/sh\nexit 0\n")
        (self.source / "bin/run.sh").chmod(0o755)
        (self.source / "big.bin").write_bytes(os.urandom(1 << 20))
        WORKSPACE.git(self.source, "add", "bin/run.sh", "big.bin")
        WORKSPACE.git(self.source, "commit", "--quiet", "-m", "more")
        head = WORKSPACE.git(self.source, "rev-parse", "HEAD")
        record = self.create("worker-a", ref=head)
        lane = Path(record["workspace"])
        self.assertEqual(record["working_tree"]["copy_mechanism"], "apfs_clone_checked")
        self.assertEqual(record["working_tree"]["content_check"], "verified_clone")
        self.assertEqual(record["working_tree"]["cloned_files"], 4)
        self.assertIsNone(record["working_tree"]["clone_stopped"])
        self.assertFalse(record["source_working_tree_copied"])
        self.assertEqual(WORKSPACE.git(lane, "rev-parse", "HEAD"), head)
        self.assertEqual(WORKSPACE.git(lane, "branch", "--show-current"), "codex/worker-a")
        self.assertEqual(WORKSPACE.git(lane, "status", "--porcelain", "--untracked-files=all"), "")
        for name in ("tracked.txt", ".gitignore", "bin/run.sh", "big.bin"):
            original, copy = os.stat(self.source / name), os.stat(lane / name)
            self.assertNotEqual((copy.st_dev, copy.st_ino), (original.st_dev, original.st_ino))
            self.assertEqual(copy.st_nlink, 1)
            self.assertEqual((lane / name).read_bytes(), (self.source / name).read_bytes())
        self.assertTrue(os.stat(lane / "bin/run.sh").st_mode & 0o100)
        self.assertFalse(os.stat(lane / "big.bin").st_mode & 0o111)
        # Copy on write in both directions: neither side's write reaches the other.
        original = (self.source / "big.bin").read_bytes()
        (lane / "big.bin").write_bytes(b"lane-private mutation")
        self.assertEqual((self.source / "big.bin").read_bytes(), original)
        (self.source / "tracked.txt").write_text("source-side mutation\n")
        self.assertEqual((lane / "tracked.txt").read_text(), "committed source\n")

    def cargo_output(self, files):
        """A source Cargo output older than now, as a finished build leaves it."""
        output = self.source / "out/cargo"
        for name, data in files.items():
            (output / name).parent.mkdir(parents=True, exist_ok=True)
            (output / name).write_bytes(data)
            os.utime(output / name, ns=(1_700_000_000_000_000_000, 1_700_000_000_000_000_000))
        return output

    def session_seed(self):
        old = "s-0000000001-0000001-" + "a" * 25
        latest = "s-0000000002-0000002-" + "b" * 25
        working = "s-0000000003-0000003-working"
        broken = "s-0000000004-0000004-" + "c" * 25
        variants = ("debug/incremental/x-0000000000001",
                    "aarch64-unknown-none/dev-fast/incremental/x-0000000000001",
                    "aarch64-unknown-none/dev-fast/incremental/x-0000000000002")
        files = {}
        omitted = set()
        for unit in variants:
            profile = unit.split("/incremental/")[0]
            files[profile + "/.fingerprint/x-0123456789abcdef/invoked.timestamp"] = b"current"
            files[profile + "/deps/libx-0123456789abcdef.rlib"] = b"artifact"
            files[profile + "/build/x/out/incremental/" + old] = b"not a rustc session"
            files[unit + "/unknown-format/data"] = b"preserve"
            for session in (latest, old, working, broken):
                prefix = unit + "/" + session
                lock = prefix.rsplit("-", 1)[0] + ".lock"
                files[lock] = b""
                files[prefix + "/dep-graph.bin"] = session.encode()
                if session != broken:
                    files[prefix + "/work-products.bin"] = b"index"
                if session != latest:
                    omitted.update((prefix, lock))
        return self.cargo_output(files), omitted, variants

    def test_cargo_seed_selects_a_finished_generation_per_profile_and_unit(self):
        output, omitted, variants = self.session_seed()
        outside = self.root / "foreign"
        outside.mkdir()
        # Never inspect a sibling cache via a link or reinterpret an unrelated subtree.
        os.symlink(outside, output / "debug/incremental/x-0000000000009")
        os.symlink(outside, output / variants[0] / "s-0000000005-0000005-working")
        before = {p.relative_to(output) for p in output.rglob("*")}
        self.assertEqual(WORKSPACE.cargo_seed_omissions(output), {output / name for name in omitted})
        self.assertEqual({p.relative_to(output) for p in output.rglob("*")}, before)
        self.assertEqual(WORKSPACE.cargo_seed_omissions(output, keep_incremental=False),
                         {output / "debug/incremental", output / "aarch64-unknown-none/dev-fast/incremental"})
        with self.assertRaisesRegex(WorkspaceError, "cargo_seed_mode_invalid"):
            self.create("bad-mode", cargo_seed_mode="force")
        self.assertFalse((self.lanes / "bad-mode").exists())
        with mock.patch.object(WORKSPACE, "seed_cargo_output") as seed:
            record = self.create("no-build", cargo_seed_mode="none")
            self.assertEqual(record["cargo_seed"], {"state": "explicitly_skipped", "seeded": False})
            seed.assert_not_called()

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone")
    def test_seeded_dep_info_names_the_lane_and_keeps_its_times(self):
        source, lane = os.fsencode(self.source), os.fsencode(self.lanes / "worker-a")
        out_dir = source + b"/out/cargo/debug/build/gen-fedcba9876543210/out"
        unit = "debug/.fingerprint/xtask-0123456789abcdef/"
        # rustc's dep-info: workspace inputs relative, the output and OUT_DIR
        # absolute. An input outside the package is absolute only in Cargo's.
        rustc = (source + b"/out/cargo/debug/deps/xtask-0123456789abcdef: xtask/src/main.rs"
                 b" xtask/src/../../abi/x.rs " + out_dir + b"/generated.rs\n\n"
                 b"xtask/src/main.rs:\n\n# env-dep:OUT_DIR=" + out_dir + b"\n")
        encoded = cargo_dep_info(
            [(0, b"src/main.rs"), (1, source + b"/xtask/src/../../abi/x.rs"),
             (1, b"debug/build/gen-fedcba9876543210/out/generated.rs")],
            [(b"KAGIROI_FB_MIN_W", b"1280"), (b"UNSET", None)])
        # A sibling checkout whose name starts like the source is another path.
        sibling = source + b"-old/out/cargo/debug/deps/old-fedcba9876543211: " + source + b"-old/x.rs\n"
        output = self.cargo_output({
            unit + "bin-xtask": b"1111222233334444",
            unit + "bin-xtask.json": b'{"local":[{"CheckDepInfo":{"dep_info":"debug/.fingerprint/'
                                     b'xtask-0123456789abcdef/dep-bin-xtask"}}]}',
            unit + "dep-bin-xtask": encoded,
            "debug/deps/xtask-0123456789abcdef.d": rustc,
            "debug/xtask.d": source + b"/out/cargo/debug/xtask: " + source + b"/xtask/src/main.rs\n",
            "debug/deps/old-fedcba9876543211.d": sibling})
        record = self.create("worker-a")
        moved = Path(record["workspace"]) / "out/cargo"
        self.assertEqual(record["cargo_seed"]["relocation"], {
            "schema": WORKSPACE.CARGO_SEED_RELOCATION_SCHEMA, "units_reused": 1,
            "units_rebuilt": [], "files_rewritten": 3})
        self.assertEqual((moved / "debug/deps/xtask-0123456789abcdef.d").read_bytes(),
                         rustc.replace(source, lane))
        self.assertEqual((moved / "debug/xtask.d").read_bytes(),
                         (output / "debug/xtask.d").read_bytes().replace(source, lane))
        self.assertEqual((moved / unit / "dep-bin-xtask").read_bytes(), cargo_dep_info(
            [(0, b"src/main.rs"), (1, lane + b"/xtask/src/../../abi/x.rs"),
             (1, b"debug/build/gen-fedcba9876543210/out/generated.rs")],
            [(b"KAGIROI_FB_MIN_W", b"1280"), (b"UNSET", None)]))
        self.assertEqual((moved / "debug/deps/old-fedcba9876543211.d").read_bytes(), sibling)
        for name in (unit + "dep-bin-xtask", "debug/deps/xtask-0123456789abcdef.d", "debug/xtask.d"):
            # Cargo compares input times with the time of its dep-info.
            self.assertEqual(os.stat(moved / name).st_mtime_ns, os.stat(output / name).st_mtime_ns)
            self.assertIn(source + b"/", (output / name).read_bytes())

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone")
    def test_a_unit_built_with_a_source_path_is_left_for_cargo_to_compile_again(self):
        source = os.fsencode(self.source)
        relative = cargo_dep_info([(0, b"src/lib.rs")])

        def unit(name, rustc=None, encoded=relative, fingerprint=b"{}"):
            files = {f"debug/.fingerprint/{name}/lib-x": b"1111222233334444",
                     f"debug/.fingerprint/{name}/lib-x.json": fingerprint,
                     f"debug/.fingerprint/{name}/dep-lib-x": encoded,
                     f"debug/deps/libx-{name[-16:]}.rlib": b"artifact"}
            if rustc is not None:
                files[f"debug/deps/x-{name[-16:]}.d"] = (
                    source + b"/out/cargo/debug/deps/libx-" + name[-16:].encode() + b".rlib: " + rustc)
            return files

        def script(name, output):
            out_dir = source + b"/out/cargo/debug/build/" + name.encode() + b"/out"
            return {f"debug/.fingerprint/{name}/run-build-script-build-script-build": b"1111222233334444",
                    f"debug/.fingerprint/{name}/run-build-script-build-script-build.json": b"{}",
                    f"debug/build/{name}/output": output.replace(b"OUT_DIR", out_dir),
                    f"debug/build/{name}/root-output": out_dir}
        files = {
            # A test comparing its compiled manifest directory with Cargo's.
            **unit("manifest-1111111111111111",
                   b"src/lib.rs\n\n# env-dep:CARGO_MANIFEST_DIR=" + source + b"/xtask\n"),
            # Registry source under the checkout (a checkout-local CARGO_HOME).
            **unit("abs-2222222222222222", source + b"/.cargo-local/registry/src/x/lib.rs\n"),
            **unit("env-3333333333333333", b"src/lib.rs\n",
                   encoded=cargo_dep_info([(0, b"src/lib.rs")], [(b"KEX", source + b"/gen")])),
            **unit("format-4444444444444444", b"src/lib.rs\n", encoded=b"\x00" + relative[1:]),
            **unit("hashed-5555555555555555", b"src/lib.rs\n",
                   fingerprint=b'{"local":[{"RerunIfChanged":{"paths":["' + source + b'/x"]}}]}'),
            **unit("missing-6666666666666666"),
            **script("kex-7777777777777777", b"cargo:rustc-env=KEX=" + source + b"/gen/kex\n"),
            # Only its OUT_DIR, which Cargo re-roots from root-output.
            **script("gen-8888888888888888",
                     b"cargo:rustc-link-search=native=OUT_DIR\ncargo:rustc-env=GEN=OUT_DIR/t.bin\n"),
            **unit("kept-9999999999999999", b"src/lib.rs\n")}
        output = self.cargo_output(files)
        record = self.create("worker-a")
        moved = Path(record["workspace"]) / "out/cargo"
        rebuilt = ["manifest-1111111111111111", "abs-2222222222222222", "env-3333333333333333",
                   "format-4444444444444444", "hashed-5555555555555555",
                   "missing-6666666666666666", "kex-7777777777777777"]
        self.assertEqual(record["cargo_seed"]["relocation"]["units_rebuilt"],
                         sorted("debug/" + name for name in rebuilt))
        self.assertEqual(record["cargo_seed"]["relocation"]["units_reused"], 2)
        for name in rebuilt:
            self.assertFalse(os.path.lexists(moved / "debug/.fingerprint" / name), name)
            self.assertFalse(os.path.lexists(moved / f"debug/deps/x-{name[-16:]}.d"), name)
            self.assertTrue(os.path.lexists(output / "debug/.fingerprint" / name), name)
        # Cargo replaces its artifact when it compiles the unit again.
        self.assertEqual((moved / "debug/deps/libx-1111111111111111.rlib").read_bytes(), b"artifact")
        for name in ("output", "root-output"):
            path = "debug/build/gen-8888888888888888/" + name
            self.assertEqual((moved / path).read_bytes(), (output / path).read_bytes())
        self.assertTrue((moved / "debug/.fingerprint/gen-8888888888888888").is_dir())
        self.assertEqual((moved / "debug/deps/x-9999999999999999.d").read_bytes(),
                         (output / "debug/deps/x-9999999999999999.d").read_bytes().replace(
                             source, os.fsencode(moved.parents[1])))

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone")
    def test_a_lane_seeded_before_relocation_or_a_failed_relocation_seeds_nothing(self):
        self.cargo_output({"debug/deps/libdep-0123.rlib": b"artifact"})
        manifest = self.source / WORKSPACE.MANIFEST
        manifest.parent.mkdir(parents=True, exist_ok=True)
        # Its output still names the checkout it was seeded from.
        manifest.write_text(json.dumps({"cargo_seed": {"state": "cloned", "seeded": True}}))
        record = self.create("worker-a")
        self.assertEqual(record["cargo_seed"]["state"], "source_seed_not_relocated")
        self.assertFalse(os.path.lexists(self.lanes / "worker-a/out/cargo"))
        manifest.write_text(json.dumps({"cargo_seed": {"state": "cloned", "seeded": True,
                                                       "relocation": {}}}))
        self.assertEqual(self.create("worker-b")["cargo_seed"]["state"], "cloned")
        with mock.patch.object(WORKSPACE, "relocate_cargo_output", side_effect=OSError("disk")):
            record = self.create("worker-c")
        self.assertEqual((record["cargo_seed"]["state"], record["cargo_seed"]["seeded"]),
                         ("relocation_failed", False))
        self.assertFalse(os.path.lexists(self.lanes / "worker-c/out/cargo"))

    def test_cargo_dep_info_rewrite_is_exact_or_refuses(self):
        names = re_module.compile(rb"(?<![A-Za-z0-9._@+/-])/src(?![A-Za-z0-9._@+-])")
        data = cargo_dep_info([(1, b"/src/a.rs"), (0, b"b.rs")], [(b"K", b"v")], checksum=True)
        moved = WORKSPACE.rewrite_cargo_dep_info(data, names, b"/lane/x")
        self.assertEqual(moved, cargo_dep_info([(1, b"/lane/x/a.rs"), (0, b"b.rs")],
                                               [(b"K", b"v")], checksum=True))
        self.assertEqual(WORKSPACE.rewrite_cargo_dep_info(moved, names, b"/other"), moved)
        for broken in (data[:-1], data + b"\x00", data[:5] + b"\x02" + data[6:],
                       cargo_dep_info([(2, b"a.rs")]),
                       cargo_dep_info([(0, b"a.rs")], [(b"K", b"/src/x")])):
            self.assertIsNone(WORKSPACE.rewrite_cargo_dep_info(broken, names, b"/lane/x"))

    def test_no_cargo_output_is_taken_from_a_source_that_has_none_or_is_building(self):
        self.assertEqual(self.create("worker-a")["cargo_seed"]["state"],
                         "source_has_no_output" if sys.platform == "darwin" else "unsupported_platform")
        self.assertFalse(os.path.lexists(self.lanes / "worker-a/out/cargo"))
        if sys.platform != "darwin":
            return
        self.session_seed()
        active = self.source / ".git/kagiroi/build-broker/active.json"
        active.parent.mkdir(parents=True)
        active.write_text("{}")
        record = self.create("worker-b")
        self.assertEqual((record["cargo_seed"]["state"], record["cargo_seed"]["seeded"]),
                         ("source_flight_active", False))
        self.assertFalse(os.path.lexists(self.lanes / "worker-b/out/cargo"))
        active.unlink()
        # A flight that starts while the output is cloned leaves nothing behind.
        real = subprocess.run
        def started(argv, *args, **kwargs):
            done = real(argv, *args, **kwargs)
            if argv[:1] == ["/bin/cp"]:
                active.write_text("{}")
            return done
        with mock.patch.object(WORKSPACE.subprocess, "run", side_effect=started):
            record = self.create("worker-c")
        self.assertEqual(record["cargo_seed"]["state"], "source_flight_started")
        self.assertFalse(os.path.lexists(self.lanes / "worker-c/out/cargo"))
        active.unlink()
        with mock.patch.object(WORKSPACE.subprocess, "run", side_effect=lambda argv, *a, **k: (
                subprocess.CompletedProcess(argv, 1, b"", b"") if argv[:1] == ["/bin/cp"] else real(argv, *a, **k))):
            record = self.create("worker-d")
        self.assertEqual(record["cargo_seed"]["state"], "clone_failed")
        self.assertFalse(os.path.lexists(self.lanes / "worker-d/out/cargo"))

    @unittest.skipUnless(sys.platform == "darwin", "APFS clone")
    def test_a_clone_that_differs_from_the_commit_is_rewritten_by_git(self):
        # A clean status that hides different bytes (an assume-unchanged entry
        # here) must not reach the lane: git hashes every clone.
        WORKSPACE.git(self.source, "update-index", "--assume-unchanged", "tracked.txt")
        (self.source / "tracked.txt").write_text("hidden local edit\n")
        self.assertEqual(WORKSPACE.git(self.source, "status", "--porcelain"), "")
        record = self.create("worker-a")
        lane = Path(record["workspace"])
        self.assertEqual(record["working_tree"]["copy_mechanism"], "apfs_clone_checked")
        self.assertEqual(record["working_tree"]["content_check"], "rewritten_by_git")
        self.assertEqual((lane / "tracked.txt").read_text(), "committed source\n")
        self.assertEqual(WORKSPACE.git(lane, "status", "--porcelain", "--untracked-files=all"), "")
        self.assertEqual((self.source / "tracked.txt").read_text(), "hidden local edit\n")

    def test_dirty_old_ref_or_unclonable_source_is_checked_out_and_says_why(self):
        (self.source / "tracked.txt").write_text("other agent WIP\n")
        self.assertEqual(self.create("worker-a")["working_tree"],
                         {"copy_mechanism": "git_checkout", "clone_stopped": "source_dirty",
                          "cloned_files": 0, "cloned_logical_bytes": 0})
        WORKSPACE.git(self.source, "checkout", "--quiet", "--", "tracked.txt")
        old = self.base
        (self.source / "second.txt").write_text("second\n")
        WORKSPACE.git(self.source, "add", "second.txt")
        WORKSPACE.git(self.source, "commit", "--quiet", "-m", "second")
        self.cargo_output({"debug/deps/libdep-0123.rlib": b"built from the other commit"})
        record = self.create("worker-b", ref=old)
        self.assertEqual(record["working_tree"]["clone_stopped"], "source_head_differs")
        if sys.platform == "darwin":
            # What git writes for the lane is newer than every seeded artifact.
            self.assertEqual(record["cargo_seed"]["state"], "cloned")
            lane = Path(record["workspace"])
            self.assertGreater(os.stat(lane / "tracked.txt").st_mtime_ns,
                               os.stat(lane / "out/cargo/debug/deps/libdep-0123.rlib").st_mtime_ns)
        with mock.patch.object(WORKSPACE, "clone_working_tree_file", return_value=False):
            record = self.create("worker-c")
        self.assertEqual(record["working_tree"]["copy_mechanism"], "git_checkout")
        self.assertEqual(record["working_tree"]["clone_stopped"], "clone_unsupported")
        lane = Path(record["workspace"])
        self.assertEqual((lane / "second.txt").read_text(), "second\n")
        self.assertEqual(WORKSPACE.git(lane, "status", "--porcelain", "--untracked-files=all"), "")
        os.symlink("tracked.txt", self.source / "link")
        WORKSPACE.git(self.source, "add", "link")
        WORKSPACE.git(self.source, "commit", "--quiet", "-m", "link")
        self.assertEqual(self.create("worker-d")["working_tree"]["clone_stopped"],
                         "tree_entry_not_regular")

    def stamped_rootfs(self, remote="https://example.invalid/kagiroi.git"):
        image = self.source / WORKSPACE.COMPAT_ROOTFS
        image.parent.mkdir(parents=True, exist_ok=True)
        image.write_bytes(b"stamped rootfs fixture")
        builder = self.source / WORKSPACE.COMPAT_ROOTFS_BUILDER
        builder.parent.mkdir(parents=True, exist_ok=True)
        builder.write_bytes(b"fixture builder, never executed")
        WORKSPACE.git(self.source, "add", str(WORKSPACE.COMPAT_ROOTFS_BUILDER))
        WORKSPACE.git(self.source, "commit", "--quiet", "-m", "builder fixture")
        if remote is not None:
            WORKSPACE.git(self.source, "remote", "add", "origin", remote)
        stamp = {"schema": WORKSPACE.COMPAT_ROOTFS_INPUTS_SCHEMA,
                 "builder_sha256": hashlib.sha256(builder.read_bytes()).hexdigest(),
                 "rootfs_sha256": hashlib.sha256(image.read_bytes()).hexdigest(),
                 "codex_native_package_sha256": None,
                 "agent_workspace_remote_url_sha256": hashlib.sha256(remote.encode()).hexdigest() if remote else None,
                 "release_proof": False}
        (self.source / WORKSPACE.COMPAT_ROOTFS_INPUTS_STAMP).write_text(json.dumps(stamp))
        return stamp

    def test_a_rootfs_is_an_independent_copy_cloned_where_the_volume_can(self):
        original = self.source / WORKSPACE.COMPAT_ROOTFS
        original.parent.mkdir(parents=True)
        original.write_bytes(os.urandom(1 << 16))
        content = original.read_bytes()
        for name, supported in (("worker-a", sys.platform == "darwin"), ("worker-b", False)):
            clone = WORKSPACE.clone_file if supported else lambda fd, path: False
            with self.subTest(supported=supported), mock.patch.object(WORKSPACE, "clone_file", clone):
                record = self.create(name)
                copied = Path(record["workspace"]) / WORKSPACE.COMPAT_ROOTFS
                self.assertEqual(record["compat_rootfs"]["copy_mechanism"],
                                 "apfs_clone" if supported else "byte_copy")
                metadata = os.stat(copied)
                self.assertEqual((metadata.st_nlink, stat.S_IMODE(metadata.st_mode)), (1, 0o600))
                self.assertNotEqual(metadata.st_ino, os.stat(original).st_ino)
                self.assertEqual(copied.read_bytes(), content)
                copied.write_bytes(b"lane-private mutation")
                self.assertEqual(original.read_bytes(), content)

    def test_a_linked_mismatched_or_changing_rootfs_never_makes_a_ready_lane(self):
        image = self.source / WORKSPACE.COMPAT_ROOTFS
        manifest = self.source / WORKSPACE.COMPAT_ROOTFS_MANIFEST
        stamp_path = self.source / WORKSPACE.COMPAT_ROOTFS_INPUTS_STAMP

        def refused(name, reason, target=None, effect=None):
            with WORKSPACE.ExitStack() as stack:
                if target is not None:
                    stack.enter_context(mock.patch.object(WORKSPACE, target, side_effect=effect))
                with self.assertRaisesRegex(WORKSPACE.WorkspaceError, reason):
                    self.create(name)
            self.assertFalse((self.lanes / name / WORKSPACE.MANIFEST).exists())

        image.parent.mkdir(parents=True)
        image.symlink_to(self.source / "tracked.txt")
        refused("linked", "symlink_path_forbidden")
        failure = json.loads((self.lanes / "linked/.git/kagiroi/parallel-workspace-failure.json").read_text())
        self.assertEqual((failure["blocked"], failure["complete"]), (True, False))
        image.unlink()
        image.write_bytes(b"fixture rootfs")
        manifest.write_text("0" * 64 + "  rootfs.cpio\n")
        refused("manifest", "compat_rootfs_manifest_mismatch")
        manifest.unlink()
        identity, calls = WORKSPACE.file_identity, []

        def changing(metadata):
            calls.append(metadata)
            value = identity(metadata)
            return value if len(calls) == 1 else (*value[:-1], value[-1] + 1)
        refused("changing", "compat_rootfs_changed_during_copy", "file_identity", changing)
        stamp = self.stamped_rootfs()
        clone = WORKSPACE.clone_file

        def change_stamp(fd, path):
            result = clone(fd, path)
            stamp_path.write_bytes(stamp_path.read_bytes() + b"\n")
            return result
        refused("stamp-changing", "compat_rootfs_inputs_changed_during_copy", "clone_file", change_stamp)
        stamp_path.write_text(json.dumps({**stamp, "agent_workspace_remote_url_sha256": "a" * 64}))
        refused("remote", "compat_rootfs_inputs_stamp_mismatch")

    def test_release_reports_retained_cargo_without_enabling_reclaim(self):
        for name, kinds in (("manual", ["workspace_cargo_drop"]), ("excluded", ["run_bulk_compress"])):
            with self.subTest(name):
                if name == "manual":
                    self.configure_storage(kinds=kinds)
                else:
                    self.configure_storage(supported=False, kinds=kinds)
                record = self.create(name)
                cache = Path(record["workspace"]) / WORKSPACE.CARGO_OUTPUT
                cache.mkdir(parents=True)
                (cache / "blob").write_bytes(b"original")
                snapshot = WORKSPACE.storage_policy_snapshot(self.source)
                with mock.patch.object(WORKSPACE, "__file__", str(self.source / "scripts/helper.py")), \
                        mock.patch.object(WORKSPACE, "storage_policy_snapshot", return_value=snapshot):
                    result, code = WORKSPACE.release_workspace(self.source, self.lanes, name,
                                                              "fixture-owner", None)
                self.assertEqual((result["lease_state"], code), ("released", 0))
                self.assertEqual(result["cargo_reclaim"],
                                 {"status": "retained", "option": "--reclaim-cargo"}
                                 if name == "manual" else {"status": "excluded"})
                self.assertEqual((cache / "blob").read_bytes(), b"original")

    def test_capacity_concurrent_claim_only_during_bootstrap(self):
        from threading import Event
        started, finish = Event(), Event()
        self.space.return_value = WORKSPACE.CREATE_MIN_FREE_BYTES + WORKSPACE.CREATE_GROWTH_BYTES
        checkout = WORKSPACE.checkout_working_tree

        def pause(origin, destination, *args):
            if destination.name == "first":
                started.set()
                self.assertTrue(finish.wait(15), "root admission held during checkout")
            return checkout(origin, destination, *args)

        with mock.patch.object(WORKSPACE, "checkout_working_tree", side_effect=pause), \
                ThreadPoolExecutor(max_workers=1) as executor:
            first = executor.submit(self.create, "first")
            try:
                self.assertTrue(started.wait(10))
                with mock.patch.object(WORKSPACE, "MAX_RESIDENT_LANES", 1):
                    with self.assertRaisesRegex(WorkspaceError, "workspace_lane_limit:resident=1"):
                        self.create("second")
                with self.assertRaisesRegex(WorkspaceError, "workspace_capacity_insufficient:.*creating=1"):
                    self.create("second")
                self.assertFalse((self.lanes / "second").exists())
                # Enough for both. The first import is still paused.
                self.space.return_value += WORKSPACE.CREATE_GROWTH_BYTES
                record = self.create("second")
                self.assertEqual(record["bootstrap_capacity"]["peer_growth_bytes"],
                                 WORKSPACE.CREATE_GROWTH_BYTES)
            finally:
                finish.set()
            self.assertTrue(first.result()["complete"])
        self.space.return_value -= WORKSPACE.CREATE_GROWTH_BYTES
        # Two idle leases hold no claims. Their actual disk use is already
        # deducted from the available space by the filesystem.
        self.assertEqual(self.create("third")["bootstrap_capacity"]["peer_growth_bytes"], 0)

    @mock.patch.object(WORKSPACE, "MAX_RESIDENT_LANES", 2)
    def test_lane_limit_counts_retained_storage_and_keeps_release_available(self):
        first = self.create("first")
        lane = Path(first["workspace"])
        (self.lanes / "other-project").mkdir()
        (self.lanes / "other-project/.git").symlink_to(lane / ".git")
        (self.lanes / "alias").symlink_to(lane)
        second = self.create("second")
        self.assertEqual(second["bootstrap_capacity"]["resident_lanes_before"], 1)
        WORKSPACE.update_lease(self.lanes, "first", first["owner"], "release")
        with self.assertRaisesRegex(WorkspaceError, "workspace_lane_limit:resident=2"):
            self.create("third")
        moved = WORKSPACE.archive_released_workspace(self.source, self.lanes, "first", first["owner"])
        self.assertEqual(moved["state"], "archived")
        with self.assertRaisesRegex(WorkspaceError, "workspace_lane_limit:resident=2"):
            self.create("third")
        self.assertFalse((self.lanes / "third").exists())
        shutil.rmtree(moved["path"])
        self.assertTrue(self.create("third")["complete"])

    def test_capacity_lost_before_seeding_releases_the_claim_and_keeps_failure(self):
        floor = WORKSPACE.CREATE_MIN_FREE_BYTES
        self.space.side_effect = (floor + WORKSPACE.CREATE_GROWTH_BYTES, floor - 1)
        with mock.patch.object(WORKSPACE, "seed_cargo_output") as copy:
            with self.assertRaisesRegex(WorkspaceError, "workspace_capacity_lost"):
                self.create("interrupted")
            copy.assert_not_called()
        lane = self.lanes / "interrupted"
        self.assertTrue((lane / "tracked.txt").is_file())
        self.assertTrue((lane / ".git/kagiroi/parallel-workspace-failure.json").is_file())
        self.assertFalse((lane / WORKSPACE.MANIFEST).exists())
        self.space.side_effect = None
        self.space.return_value = floor + WORKSPACE.CREATE_GROWTH_BYTES
        self.assertEqual(self.create("next")["bootstrap_capacity"]["peer_growth_bytes"], 0)

    def test_capacity_dead_creator_leaves_no_claim_or_peer_writes(self):
        self.lanes.mkdir()
        child = """import os, runpy, sys
from pathlib import Path
module = runpy.run_path(sys.argv[1])
reserve = module["_reserve_creation"]
reserve.__globals__["_available_bytes"] = lambda fd: 1 << 40
fd, _ = reserve(Path(sys.argv[2]), "stopped", module["CREATE_MIN_FREE_BYTES"])
os._exit(0)
"""
        subprocess.run([sys.executable, "-I", "-S", "-B", "-c", child, str(SCRIPT), str(self.lanes)],
                       check=True, timeout=10)
        outside = self.root / "foreign"
        outside.mkdir()
        (self.lanes / "alias").symlink_to(outside, target_is_directory=True)
        self.space.return_value = WORKSPACE.CREATE_MIN_FREE_BYTES + WORKSPACE.CREATE_GROWTH_BYTES
        self.assertEqual(self.create("next")["bootstrap_capacity"]["peer_growth_bytes"], 0)
        self.assertEqual(list((self.lanes / "stopped").iterdir()), [])
        self.assertEqual(list(outside.iterdir()), [])

    def test_unsafe_names_roots_owners_and_environments_create_nothing(self):
        target, linked = self.root / "target", self.root / "linked"
        target.mkdir()
        (self.root / "alias").symlink_to(target, target_is_directory=True)
        WORKSPACE.git(self.source, "worktree", "add", "--quiet", "--detach", str(linked), self.base)
        overlap = "source_workspace_path_overlap"
        cases = [(self.lanes, name, {}, "workspace_name_invalid")
                 for name in ("../source", "worker/a", "-option", "", "UPPER", "a" * 65)]
        cases += [(root, "worker-a", {}, reason) for root, reason in (
            (self.source / ".agents/lanes", overlap), (self.root / "source-parallel", overlap),
            (linked / "lanes", overlap), (self.root / "alias", "symlink_path_forbidden"),
            (self.root / "CloudStorage/lanes", "cloud_backed_path_forbidden"))]
        cases += [(self.lanes, "worker-a", options, "") for options in (
            {"owner": ""}, {"owner": "bad owner"}, {"ttl_hours": 0}, {"ttl_hours": 721}, {"ttl_hours": True})]
        cases.append((self.lanes, "worker-a", {"ref": "missing-ref"}, "git_command_failed:rev-parse"))
        for root, name, options, reason in cases:
            with self.subTest(root=root, name=name, options=options):
                with self.assertRaisesRegex(WORKSPACE.WorkspaceError, reason):
                    WORKSPACE.create_workspace(self.source, root, name,
                                               **{"owner": "o", "ttl_hours": 1, **options})
                self.assertEqual(root.exists(), root.name == "alias")
        for name in ("CARGO_TARGET_DIR", "KAGIROI_OUT_DIR", "CARGO_BUILD_TARGET_DIR",
                     "KAGIROI_BUILD_BROKER_STATE_DIR", "KAGIROI_BUILD_BROKER_EVIDENCE_DIR"):
            with self.subTest(name=name), mock.patch.dict(os.environ, {name: "/shared/output"}):
                with self.assertRaisesRegex(WORKSPACE.WorkspaceError, "shared_output_environment_forbidden"):
                    self.create("worker-a")
        self.assertFalse(self.lanes.exists())
        self.assertEqual(list(target.iterdir()), [])

    def test_lease_records_owner_and_finite_expiry_and_only_owner_can_release(self):
        record = self.create("worker-a", owner="session-a", ttl_hours=2)
        lease = record["lease"]
        self.assertEqual(lease["owner"], "session-a")
        self.assertEqual(lease["state"], "active")
        self.assertEqual(lease["lease_expires_at_unix"] - lease["updated_at_unix"], 7200)
        self.assertFalse(lease["acceptance_eligible"])
        status = WORKSPACE.workspace_status(self.lanes, "worker-a")
        self.assertEqual(status["lease_state"], "active")
        with self.assertRaisesRegex(WORKSPACE.WorkspaceError, "owner_mismatch"):
            WORKSPACE.update_lease(self.lanes, "worker-a", "session-b", "release")
        renewed = WORKSPACE.update_lease(self.lanes, "worker-a", "session-a", "renew", 5)
        self.assertEqual(renewed["lease"]["generation"], 2)
        released = WORKSPACE.update_lease(self.lanes, "worker-a", "session-a", "release")
        self.assertEqual(released["lease_state"], "released")
        self.assertFalse(released["lease"]["dirty_at_release"])
        with self.assertRaisesRegex(WORKSPACE.WorkspaceError, "lease_released"):
            WORKSPACE.update_lease(self.lanes, "worker-a", "session-a", "renew", 5)
        lease_path = self.lanes / "worker-a" / WORKSPACE.LEASE
        lease_path.write_text(json.dumps({**lease, "lease_expires_at_unix": 1}))
        self.assertEqual(WORKSPACE.workspace_status(self.lanes, "worker-a")["lease_state"], "expired")
        lease_path.unlink()
        self.assertEqual(WORKSPACE.workspace_status(self.lanes, "worker-a")["lease_state"], "legacy_unleased")
        # These record the claim only; the lane and its source stay present.
        self.assertTrue((self.lanes / "worker-a/tracked.txt").exists())

    # #239: execution readiness (read-only diagnosis before an outer slot wait).
    GENERATION = "ab" * 32

    def readiness_lane(self, name="worker-r", rootfs=False):
        if rootfs:
            original = self.source / WORKSPACE.COMPAT_ROOTFS
            original.parent.mkdir(parents=True, exist_ok=True)
            original.write_bytes(b"fixture rootfs\x00" * 4096)
            (self.source / WORKSPACE.COMPAT_ROOTFS_PACKAGES).write_text("fixture=true\n")
        return Path(self.create(name)["workspace"])

    def fake_broker(self, lane, answer=None, code=0):
        entry = lane / WORKSPACE.BROKER_ENTRY
        entry.parent.mkdir(parents=True, exist_ok=True)
        (lane / WORKSPACE.BROKER_ENTRY_LOCK).write_text("{}\n")
        if answer is None:
            answer = {"schema": WORKSPACE.SOURCE_GENERATION_SCHEMA, "algorithm": "sha256",
                      "digest": "sha256:" + self.GENERATION, "internal_key": self.GENERATION}
        entry.write_text("#!/bin/sh\n"
                         "test \"$#\" -eq 1 && test \"$1\" = --print-source-generation || exit 64\n"
                         f"printf '%s\\n' '{json.dumps(answer)}'\nexit {code}\n")
        entry.chmod(0o700)

    def host_admission_config(self, lane, **overrides):
        ledger = self.root / "ledger"
        ledger.mkdir(exist_ok=True)
        value = {"schema": "kagiroi.host_ram.checkout_config.v1", "mode": "isolated_fixture",
                 "ledger_dir": str(ledger),
                 "policy": {"contract": "kagiroi.host_ram.policy.v3", "max_root_grants": 4,
                            "controller_headroom_bytes": 4 << 30},
                 "admission_wait_ms": 900000, "delegating_resident_bytes": 256 << 20,
                 "acceptance_eligible": False, "release_proof": False, **overrides}
        path = lane / WORKSPACE.HOST_ADMISSION_CONFIG
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(value))
        path.chmod(0o600)
        return path

    def boundary_capture(self, lane, generation, scope=None, command=None):
        for index, (_, capture, log, canonical_scope, argv) in enumerate(WORKSPACE.BOUNDARY_CAPTURES):
            terminal = lane / WORKSPACE.BROKER_TERMINAL_ROOT / f"owner{index}" / "1.n" / "terminal.json"
            terminal.parent.mkdir(parents=True, exist_ok=True)
            terminal.write_text(json.dumps({"source_generation": generation}))
            (terminal.parent / "result.json").write_text(json.dumps({
                "command": list(argv) if command is None else command,
                "request_metadata": {"scope_digest": hashlib.sha256(
                    (scope or canonical_scope).encode()).hexdigest(),
                                     "scope_in_action_identity": False}}))
            (lane / capture).parent.mkdir(parents=True, exist_ok=True)
            (lane / capture).write_text("{}")
            (lane / log).write_text(f"evidence=out/run/build-singleflight/child.json\nevidence={terminal}\n")

    def test_readiness_profiles_broker_answers_and_item_isolation(self):
        lane = self.readiness_lane()
        with self.subTest("a bare lane reports every gap before any wait"):
            result = WORKSPACE.execution_readiness(lane, "dev-cycle")
            items = result["items"]
            self.assertEqual((items["broker"]["status"], items["broker"]["reason"]),
                             ("not_ready", "broker_entry_missing"))
            self.assertEqual(items["broker"]["repair"], WORKSPACE.BROKER_INSTALL)
            self.assertEqual(items["host_admission"]["reason"], "host_admission_config_missing")
            self.assertEqual(items["compat_rootfs"]["reason"], "compat_rootfs_missing")
            self.assertIn("prepare worker-r", items["host_admission"]["repair"])
            # No entry adds a rootfs to an existing lane: manual guidance, no command.
            self.assertTrue(items["compat_rootfs"]["repair"].startswith("manual: "))
            self.assertNotIn("--compat-rootfs-from", items["compat_rootfs"]["repair"])
            self.assertIn("--host-admission-from", items["host_admission"]["repair"])
            self.assertIn("--owner fixture-owner", items["host_admission"]["repair"])
            # The boundary captures depend on the plan: reported, never blocking.
            self.assertEqual(items["boundary_metadata"]["required"], "plan_dependent")
            self.assertEqual(items["boundary_metadata"]["status"], "not_ready")
            self.assertEqual(result["blocking_items"], ["broker", "host_admission", "compat_rootfs"])
            self.assertEqual(result["plan_dependent_warnings"], ["boundary_metadata"])
            self.assertFalse(result["ready"])
            self.assertTrue(result["runtime_checks_kept"])
            self.assertFalse(result["acceptance_eligible"])
            for item in items.values():
                self.assertIsInstance(item["elapsed_ms"], int)
            self.assertIsInstance(result["elapsed_ms"], int)
        with self.subTest("items the profile does not need are not_required"):
            self.fake_broker(lane)
            result = WORKSPACE.execution_readiness(lane, "broker-command")
            self.assertTrue(result["ready"])
            self.assertEqual(result["items"]["broker"]["source_generation"], "sha256:" + self.GENERATION)
            for item in ("host_admission", "compat_rootfs", "boundary_metadata"):
                self.assertEqual(result["items"][item]["status"], "not_required")
                self.assertIs(result["items"][item]["required"], False)
        with self.subTest("an item that raises is not_checked and the other items still run"):
            with mock.patch.object(WORKSPACE, "compat_rootfs_readiness", side_effect=OSError(5, "EIO")):
                result = WORKSPACE.execution_readiness(lane, "dev-cycle")
            item = result["items"]["compat_rootfs"]
            self.assertEqual((item["status"], item["reason"]), ("not_checked", "readiness_check_failed"))
            self.assertIn("OSError", item["detail"])
            self.assertIsInstance(item["elapsed_ms"], int)
            self.assertEqual(result["items"]["broker"]["status"], "ready")
            self.assertEqual(result["items"]["host_admission"]["status"], "not_ready")
            self.assertIn("compat_rootfs", result["blocking_items"])
        with self.subTest("the broker's own refusal is kept and points at the installer"):
            self.fake_broker(lane, {"blocked": True, "blocking_reason": "broker_entry_source_stale"}, 78)
            broker = WORKSPACE.execution_readiness(lane, "broker-command")["items"]["broker"]
            self.assertEqual((broker["status"], broker["reason"], broker["exit_code"]),
                             ("not_ready", "broker_entry_source_stale", 78))
            self.assertEqual(broker["repair"], WORKSPACE.BROKER_INSTALL)
            self.fake_broker(lane, {"blocked": True,
                                    "blocking_reason": "native_execution_domain_required_for_secret_bearing_execution"}, 78)
            broker = WORKSPACE.execution_readiness(lane, "broker-command")["items"]["broker"]
            self.assertEqual(broker["reason"], "native_execution_domain_required_for_secret_bearing_execution")
            self.assertNotEqual(broker["repair"], WORKSPACE.BROKER_INSTALL)
            self.fake_broker(lane, {"schema": "unexpected"}, 0)
            broker = WORKSPACE.execution_readiness(lane, "broker-command")["items"]["broker"]
            self.assertEqual((broker["status"], broker["reason"]), ("not_ready", "broker_query_rejected"))

    def test_host_admission_uses_the_existing_reader_and_names_what_it_did_not_check(self):
        lane = self.readiness_lane()
        path = self.host_admission_config(lane)
        item = WORKSPACE.host_admission_readiness(lane)
        self.assertEqual((item["status"], item["mode"]), ("ready_partial", "isolated_fixture"))
        self.assertTrue(item["not_checked"])
        path.chmod(0o644)
        self.assertEqual(WORKSPACE.host_admission_readiness(lane)["reason"], "artifact_identity_invalid")
        for overrides, reason in (
                ({"admission_wait_ms": 900001}, "host_admission_config_invalid"),
                ({"delegating_resident_bytes": 5 << 30}, "host_admission_delegating_resident_invalid"),
                ({"delegating_resident_bytes": 0}, "host_admission_delegating_resident_invalid"),
                ({"mode": "shared"}, "host_admission_ledger_scope_invalid"),
                ({"extra": 1}, "host_admission_checkout_config_invalid")):
            with self.subTest(overrides=overrides):
                (lane / WORKSPACE.HOST_ADMISSION_CONFIG).unlink()
                self.host_admission_config(lane, **overrides)
                item = WORKSPACE.host_admission_readiness(lane)
                self.assertEqual((item["status"], item["reason"]), ("not_ready", reason))

    def test_an_origin_is_read_like_the_canonical_reader_reads_it(self):
        # xtask build.rs reads the same cases.
        cases = json.loads((SCRIPT.parents[1] / "xtask/support/compat-rootfs-origin-cases.v1.json").read_bytes())
        read = lambda origin: WORKSPACE.github_ssh_as_https(origin) or origin
        for origin, address in cases["read_as"].items():
            with self.subTest(origin=origin):
                self.assertEqual(read(origin), address)
                self.assertTrue(WORKSPACE.rootfs_remote_url_allowed(address))
        for origin in cases["refused"]:
            with self.subTest(origin=origin):
                self.assertFalse(WORKSPACE.rootfs_remote_url_allowed(read(origin)))
        # An address that is not https is accepted as an origin only.
        for ssh in ("git@github.com:a/b.git", "ssh://git@github.com/a/b.git"):
            self.assertFalse(WORKSPACE.rootfs_remote_url_allowed(ssh))

    def test_the_rootfs_remote_is_the_https_address_of_an_ssh_clone_and_none_without_an_origin(self):
        name, https = "KAGIROI_AGENT_WORKSPACE_REMOTE_URL", "https://github.com/a/b.git"
        with mock.patch.dict(os.environ):
            os.environ.pop(name, None)
            # A checkout made from a source archive has no origin.
            self.assertIsNone(WORKSPACE.rootfs_remote_input(self.source))
            WORKSPACE.git(self.source, "remote", "add", "origin", "git@github.com:a/b.git")
            self.assertEqual(WORKSPACE.rootfs_remote_input(self.source), https)
            WORKSPACE.git(self.source, "remote", "set-url", "origin", "https://name:hidden@github.com/a/b.git")
            for explicit in ({}, {name: "git@github.com:a/b.git"}):
                with mock.patch.dict(os.environ, explicit), self.assertRaises(WORKSPACE.WorkspaceError) as refused:
                    WORKSPACE.rootfs_remote_input(self.source)
                self.assertRegex(str(refused.exception), "^compat_rootfs_remote_url_invalid: .*Set " + name)
                self.assertNotIn("hidden", str(refused.exception))
            with mock.patch.dict(os.environ, {name: https}):
                self.assertEqual(WORKSPACE.rootfs_remote_input(self.source), https)

    def test_a_refused_origin_says_what_to_do_in_the_readiness_report(self):
        with mock.patch.dict(os.environ):
            os.environ.pop("KAGIROI_AGENT_WORKSPACE_REMOTE_URL", None)
            self.stamped_rootfs()
            (self.source / WORKSPACE.COMPAT_ROOTFS_PACKAGES).write_text("fixture=true\n")
            digest = hashlib.sha256((self.source / WORKSPACE.COMPAT_ROOTFS).read_bytes()).hexdigest()
            (self.source / WORKSPACE.COMPAT_ROOTFS_MANIFEST).write_text(f"{digest}  rootfs.cpio\n")
            WORKSPACE.git(self.source, "remote", "set-url", "origin", "ssh://git@example.invalid/a/b.git")
            item = WORKSPACE.compat_rootfs_readiness(self.source)
        self.assertEqual((item["status"], item["reason"]), ("not_ready", "compat_rootfs_remote_url_invalid"))
        self.assertEqual(item["repair"], "manual: " + WORKSPACE.COMPAT_ROOTFS_REMOTE_REPAIR)

    def test_stamped_rootfs_is_ready_only_with_the_input_contract_the_canonical_reader_uses(self):
        with mock.patch.dict(os.environ):
            os.environ.pop("KAGIROI_AGENT_WORKSPACE_REMOTE_URL", None)
            self.stamped_rootfs()
            (self.source / WORKSPACE.COMPAT_ROOTFS_PACKAGES).write_text("fixture=true\n")
            copied = Path(self.create("worker-p")["workspace"])
            item = WORKSPACE.compat_rootfs_readiness(copied)
            self.assertEqual((item["status"], item["inputs_stamp"]),
                             ("ready_partial", "matches_rootfs_builder_and_remote_input"))
            # A stamped rootfs copied into a lane made without it: the canonical
            # reader finds no remote input in the lane manifest and would treat
            # the rootfs as stale, so the diagnosis must not call it ready.
            placed = Path(self.create("worker-q", copy_rootfs=False)["workspace"])
            (placed / WORKSPACE.COMPAT_ROOTFS).parent.mkdir(parents=True)
            for relative in (WORKSPACE.COMPAT_ROOTFS, WORKSPACE.COMPAT_ROOTFS_PACKAGES,
                             WORKSPACE.COMPAT_ROOTFS_INPUTS_STAMP):
                shutil.copyfile(self.source / relative, placed / relative)
            digest = hashlib.sha256((placed / WORKSPACE.COMPAT_ROOTFS).read_bytes()).hexdigest()
            (placed / WORKSPACE.COMPAT_ROOTFS_MANIFEST).write_text(f"{digest}  rootfs.cpio\n")
            item = WORKSPACE.compat_rootfs_readiness(placed)
        self.assertEqual((item["status"], item["reason"]),
                         ("not_ready", "compat_rootfs_inputs_remote_mismatch"))
        self.assertTrue(item["repair"].startswith("manual: "))

    def test_boundary_captures_bound_stale_unknown_and_unreadable(self):
        lane = self.readiness_lane()
        self.fake_broker(lane)
        with self.subTest("every capture names where the validator looks"):
            item = WORKSPACE.execution_readiness(lane, "dev-cycle")["items"]["boundary_metadata"]
            kernel = item["captures"]["kernel"]
            self.assertEqual((kernel["scope"], kernel["log_path"], kernel["timeout_secs"]),
                             ("boundary-policy-v2-cargo-metadata",
                              "out/review/boundary-policy-v2/cargo-metadata-broker.log", 600))
            self.assertEqual(item["repair"].split(" && ")[0], "mkdir -p out/review/boundary-policy-v2")
            self.assertEqual(item["repair"].split(" && ")[1:],
                             [capture["repair"] for capture in item["captures"].values()])
            self.assertEqual(kernel["broker_arguments"][:2], ["--scope", "boundary-policy-v2-cargo-metadata"])
        self.boundary_capture(lane, self.GENERATION)
        with self.subTest("bound to the current source generation"):
            result = WORKSPACE.execution_readiness(lane, "broker-command", ["boundary_metadata"])
            item = result["items"]["boundary_metadata"]
            self.assertEqual((item["status"], item["required"]), ("ready_partial", True))
            self.assertTrue(result["ready"])
        with self.subTest("without a current generation the binding is not checked, not passed"):
            self.assertEqual(WORKSPACE.boundary_metadata_readiness(lane, None)["status"], "not_checked")
        with self.subTest("stale"):
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + "cd" * 32)["captures"]["kernel"]
            self.assertEqual((capture["status"], capture["reason"]),
                             ("not_ready", "capture_stale_for_source_generation"))
            self.assertIn("--capture-stdout", capture["repair"])
        kernel_log = lane / WORKSPACE.BOUNDARY_CAPTURES[0][2]
        with self.subTest("an oversized log is unreadable"):
            saved = kernel_log.read_bytes()
            kernel_log.write_bytes(b"x" * ((1 << 20) + 1))
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + self.GENERATION)["captures"]["kernel"]
            self.assertEqual((capture["status"], capture["reason"]), ("not_ready", "capture_log_unreadable"))
            kernel_log.write_bytes(saved)
        with self.subTest("a log without one canonical terminal reference"):
            saved = kernel_log.read_bytes()
            kernel_log.write_text("evidence=out/run/build-broker/owner-artifacts-v2/x/1.n/terminal.json\n")
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + self.GENERATION)["captures"]["kernel"]
            self.assertEqual(capture["reason"], "capture_terminal_reference_invalid")
            kernel_log.write_bytes(saved)
        with self.subTest("a capture adopted from a flight under another scope"):
            self.boundary_capture(lane, self.GENERATION, scope="metadata-ad-hoc")
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + self.GENERATION)["captures"]["kernel"]
            self.assertEqual((capture["status"], capture["reason"]), ("not_ready", "capture_scope_not_canonical"))
            self.assertEqual(capture["expected_scope_digest"],
                             hashlib.sha256(b"boundary-policy-v2-cargo-metadata").hexdigest())
            self.assertIn("--scope boundary-policy-v2-cargo-metadata", capture["repair"])
        with self.subTest("another cargo argv"):
            self.boundary_capture(lane, self.GENERATION, command=["cargo", "metadata"])
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + self.GENERATION)["captures"]["kernel"]
            self.assertEqual(capture["reason"], "capture_command_not_canonical")
        with self.subTest("a missing result.json is not a pass"):
            self.boundary_capture(lane, self.GENERATION)
            (lane / WORKSPACE.BROKER_TERMINAL_ROOT / "owner0/1.n/result.json").unlink()
            capture = WORKSPACE.boundary_metadata_readiness(lane, "sha256:" + self.GENERATION)["captures"]["kernel"]
            self.assertEqual(capture["reason"], "capture_result_unreadable")
        self.boundary_capture(lane, self.GENERATION)
        with self.subTest("a FIFO log is a missing capture and the pass continues"):
            kernel_log.unlink()
            os.mkfifo(kernel_log)
            result = WORKSPACE.execution_readiness(lane, "dev-cycle", ["boundary_metadata"])
            items = result["items"]
            self.assertEqual(set(items), set(WORKSPACE.READINESS_ITEMS))
            self.assertEqual(items["boundary_metadata"]["captures"]["kernel"]["reason"], "capture_missing")
            self.assertEqual(items["broker"]["status"], "ready")
            self.assertEqual(result["blocking_items"], ["host_admission", "compat_rootfs", "boundary_metadata"])

    def test_status_readiness_cli_keeps_status_and_exits_75_when_not_ready(self):
        self.readiness_lane()
        command = [sys.executable, "-I", "-S", str(SCRIPT), "status", "worker-r",
                   "--source", str(self.source), "--root", str(self.lanes)]
        plain = subprocess.run(command, capture_output=True, text=True)
        self.assertEqual(plain.returncode, 0)
        self.assertNotIn("execution_readiness", json.loads(plain.stdout))
        checked = subprocess.run(command + ["--readiness", "dev-cycle"], capture_output=True, text=True)
        self.assertEqual(checked.returncode, WORKSPACE.READINESS_NOT_READY_EXIT)
        value = json.loads(checked.stdout)
        self.assertEqual(value["status"], "isolated_workspace_ready")
        self.assertFalse(value["execution_readiness"]["ready"])
        orphan = subprocess.run(command + ["--require", "broker"], capture_output=True, text=True)
        self.assertEqual(orphan.returncode, 78)
        self.assertEqual(json.loads(orphan.stdout)["blocking_reason"], "readiness_profile_required")

    # #239: lane preparation (host admission config and compat rootfs set).
    def home(self):
        home = self.root / "home"
        (home / ".kagiroi/host-ram").mkdir(parents=True, exist_ok=True)
        patcher = mock.patch.dict(os.environ, {"HOME": str(home)})
        patcher.start()
        self.addCleanup(patcher.stop)
        os.environ.pop("KAGIROI_AGENT_WORKSPACE_REMOTE_URL", None)
        return home

    def shared_admission(self, path, **overrides):
        value = {"schema": "kagiroi.host_ram.checkout_config.v1", "mode": "shared",
                 "ledger_dir": str(Path(os.environ["HOME"]) / ".kagiroi/host-ram"),
                 "policy": {"contract": "kagiroi.host_ram.policy.v3", "max_root_grants": 4,
                            "controller_headroom_bytes": 4 << 30, "budget_permille": 750},
                 "admission_wait_ms": 900000, "delegating_resident_bytes": 256 << 20,
                 "acceptance_eligible": False, "release_proof": False, "storage_parent": None,
                 **overrides}
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(value, indent=1))
        path.chmod(0o600)
        return path

    def plain_rootfs(self, checkout, payload=b"fixture rootfs\x00" * 4096):
        image = checkout / WORKSPACE.COMPAT_ROOTFS
        image.parent.mkdir(parents=True, exist_ok=True)
        image.write_bytes(payload)
        (checkout / WORKSPACE.COMPAT_ROOTFS_PACKAGES).write_text("fixture=true\n")
        for stale in (WORKSPACE.COMPAT_ROOTFS_MANIFEST, WORKSPACE.COMPAT_ROOTFS_INPUTS_STAMP):
            if (checkout / stale).exists():
                (checkout / stale).unlink()

    def test_create_places_the_sources_portable_config_and_rootfs(self):
        self.home()
        config = self.shared_admission(self.source / WORKSPACE.HOST_ADMISSION_CONFIG)
        self.plain_rootfs(self.source)
        record = self.create("worker-a")
        lane = Path(record["workspace"])
        placed = lane / WORKSPACE.HOST_ADMISSION_CONFIG
        self.assertEqual(placed.read_bytes(), config.read_bytes())
        metadata = os.lstat(placed)
        self.assertEqual((stat.S_IMODE(metadata.st_mode), metadata.st_nlink), (0o600, 1))
        self.assertNotEqual(metadata.st_ino, os.lstat(config).st_ino)
        self.assertEqual((record["host_admission"]["state"], record["host_admission"]["source"]),
                         ("placed", str(config)))
        self.assertTrue(record["compat_rootfs"]["copied"])
        summary = record["execution_readiness_summary"]
        self.assertEqual(summary["items"]["host_admission"]["status"], "ready_partial")
        self.assertEqual(summary["items"]["compat_rootfs"]["status"], "ready_partial")
        self.assertEqual(summary["blocking_items"], ["broker"])
        # Leases, entry-locks and broker state of the source are never copied.
        self.assertFalse((lane / "out").exists())
        self.assertFalse((lane / ".git/kagiroi/build-broker").exists())

    def test_source_config_that_is_lane_specific_or_unreadable_is_not_placed(self):
        home = self.home()
        for name, overrides, reason in (
                ("worker-a", {"mode": "isolated_fixture", "ledger_dir": str(self.root / "private-ledger")},
                 "host_admission_config_not_portable:mode"),
                ("worker-b", {"storage_parent": {"task": "x"}}, "host_admission_config_not_portable:storage_parent"),
                ("worker-c", {"ledger_dir": str(home / "elsewhere")}, "host_admission_config_not_portable:ledger_dir")):
            with self.subTest(reason=reason):
                (self.source / WORKSPACE.HOST_ADMISSION_CONFIG).unlink(missing_ok=True)
                self.shared_admission(self.source / WORKSPACE.HOST_ADMISSION_CONFIG, **overrides)
                record = self.create(name)
                self.assertEqual((record["host_admission"]["state"], record["host_admission"]["reason"]),
                                 ("source_config_not_placed", reason))
                self.assertFalse(os.path.lexists(Path(record["workspace"]) / WORKSPACE.HOST_ADMISSION_CONFIG))
        with self.subTest("a Task's lane gets no config from its creator"):
            (self.source / WORKSPACE.HOST_ADMISSION_CONFIG).unlink()
            self.shared_admission(self.source / WORKSPACE.HOST_ADMISSION_CONFIG)
            record = self.create("worker-t", owner="kagiroi-task:fixture")
            self.assertEqual(record["host_admission"]["state"], "task_lane_config_owned_by_task")

    def test_explicit_inputs_are_checked_before_the_lane_exists(self):
        home = self.home()
        inputs = self.root / "inputs"
        good = self.shared_admission(inputs / "good.json")
        cases = []
        cases.append(("symlink", lambda: (inputs / "link.json").symlink_to(good) or inputs / "link.json",
                      "symlink_path_forbidden"))
        def fifo():
            os.mkfifo(inputs / "fifo.json")
            return inputs / "fifo.json"
        cases.append(("fifo", fifo, "host_admission_source_artifact_identity_invalid"))
        def oversized():
            path = inputs / "big.json"
            path.write_bytes(b" " * ((1 << 20) + 1))
            path.chmod(0o600)
            return path
        cases.append(("oversized", oversized, "host_admission_source_artifact_identity_invalid"))
        def group_readable():
            path = self.shared_admission(inputs / "group.json")
            path.chmod(0o640)
            return path
        cases.append(("group readable", group_readable, "host_admission_source_artifact_identity_invalid"))
        def duplicate_key():
            path = inputs / "dup.json"
            path.write_text(good.read_text()[:-1] + ', "mode": "shared"}')
            path.chmod(0o600)
            return path
        cases.append(("duplicate key", duplicate_key, "host_admission_source_json_invalid"))
        cases.append(("lane-specific", lambda: self.shared_admission(
            inputs / "fixture.json", mode="isolated_fixture", ledger_dir=str(self.root / "l")),
                      "host_admission_config_not_portable:mode"))
        cases.append(("policy contract", lambda: self.shared_admission(
            inputs / "policy.json", policy={"contract": "other", "max_root_grants": 4,
                                            "controller_headroom_bytes": 1 << 30}),
                      "host_admission_config_invalid:contract"))
        cases.append(("missing", lambda: inputs / "absent.json", "host_admission_source_missing"))
        for index, (label, make, reason) in enumerate(cases):
            with self.subTest(label):
                path = make()
                with self.assertRaisesRegex(WORKSPACE.WorkspaceError, re_module.escape(reason)):
                    self.create(f"worker-{index}", host_admission_from=path)
                self.assertFalse((self.lanes / f"worker-{index}").exists())
        with self.subTest("an explicit config is placed byte for byte"):
            record = self.create("worker-e", host_admission_from=good)
            self.assertEqual((Path(record["workspace"]) / WORKSPACE.HOST_ADMISSION_CONFIG).read_bytes(),
                             good.read_bytes())
            self.assertEqual(record["host_admission"]["placed_by"], "create")
        del home

    def test_prepare_retrofits_a_lane_and_repeats_without_growth(self):
        self.home()
        config = self.shared_admission(self.root / "inputs/host-admission.json")
        lane = Path(self.create("worker-a", copy_rootfs=False)["workspace"])
        original = (lane / WORKSPACE.MANIFEST).read_bytes()
        with self.subTest("an invalid input is refused before the lane is touched"):
            listing = sorted(os.listdir(lane / ".git/kagiroi"))
            bad = self.shared_admission(self.root / "inputs/bad.json", mode="isolated_fixture",
                                        ledger_dir=str(self.root / "l"))
            with self.assertRaisesRegex(WorkspaceError, "not_portable"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=bad)
            self.assertEqual(sorted(os.listdir(lane / ".git/kagiroi")), listing)
            self.assertEqual((lane / WORKSPACE.MANIFEST).read_bytes(), original)
        with self.subTest("a failed manifest update leaves a placed config that a rerun records"):
            with mock.patch.object(WORKSPACE, "_replace_manifest", side_effect=OSError(5, "EIO")):
                with self.assertRaises(OSError):
                    WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            self.assertEqual((lane / WORKSPACE.HOST_ADMISSION_CONFIG).read_bytes(), config.read_bytes())
            self.assertEqual((lane / WORKSPACE.MANIFEST).read_bytes(), original)
            again = WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            self.assertEqual(again["prepared"]["host_admission"]["state"], "already_present")
            self.assertEqual(again["manifest_updated"], ["host_admission"])
            self.assertEqual(json.loads((lane / WORKSPACE.MANIFEST).read_text())["host_admission"]["state"], "placed")
            (lane / WORKSPACE.HOST_ADMISSION_CONFIG).unlink()
            (lane / WORKSPACE.MANIFEST).write_bytes(original)
        first = WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner",
                                            host_admission_from=config, profile="dev-cycle-live")
        self.assertEqual(first["prepared"]["host_admission"]["state"], "placed")
        self.assertEqual(first["manifest_updated"], ["host_admission"])
        items = first["execution_readiness_summary"]["items"]
        self.assertEqual(items["host_admission"]["status"], "ready_partial")
        # prepare places no rootfs: the item stays a manual repair.
        self.assertEqual(items["compat_rootfs"]["reason"], "compat_rootfs_missing")
        self.assertFalse(os.path.lexists(lane / "dist"))
        self.assertFalse(first["leases_entry_locks_or_broker_state_copied"])
        target = lane / WORKSPACE.HOST_ADMISSION_CONFIG
        inode, listing = os.lstat(target).st_ino, sorted(os.listdir(lane / ".git/kagiroi"))
        manifest_bytes = (lane / WORKSPACE.MANIFEST).read_bytes()
        with self.subTest("repeating verifies in place: nothing placed twice, nothing left behind"):
            second = WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner",
                                                 host_admission_from=config)
            self.assertEqual(second["prepared"]["host_admission"]["state"], "already_present")
            self.assertEqual(second["manifest_updated"], [])
            self.assertEqual(os.lstat(target).st_ino, inode)
            self.assertEqual(os.lstat(target).st_nlink, 1)
            self.assertEqual(sorted(os.listdir(lane / ".git/kagiroi")), listing)
            self.assertEqual((lane / WORKSPACE.MANIFEST).read_bytes(), manifest_bytes)
        with self.subTest("a different config is a conflict, never an overwrite"):
            other = self.shared_admission(self.root / "inputs/other.json", admission_wait_ms=1000)
            with self.assertRaisesRegex(WorkspaceError, "host_admission_destination_conflict"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=other)
            self.assertEqual((lane / WORKSPACE.HOST_ADMISSION_CONFIG).read_bytes(), config.read_bytes())

    def test_prepare_does_not_read_unconfirmed_state_as_absent(self):
        self.home()
        config = self.shared_admission(self.root / "inputs/host-admission.json")
        lane = Path(self.create("worker-a")["workspace"])
        target = lane / WORKSPACE.HOST_ADMISSION_CONFIG
        with self.subTest("a FIFO where the config belongs is not an absent config"):
            os.mkfifo(target)
            with self.assertRaisesRegex(WorkspaceError, "host_admission_destination_unverifiable"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            target.unlink()
        with self.subTest("a placement stopped between link and unlink is finished and re-verified"):
            WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            os.link(target, lane / WORKSPACE.HOST_ADMISSION_PLACING)
            self.assertEqual(os.lstat(target).st_nlink, 2)
            again = WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            self.assertEqual(again["prepared"]["host_admission"]["state"], "already_present")
            self.assertEqual(os.lstat(target).st_nlink, 1)
            self.assertFalse(os.path.lexists(lane / WORKSPACE.HOST_ADMISSION_PLACING))
        with self.subTest("owner-only, active lease, not a Task lane"):
            with self.assertRaisesRegex(WorkspaceError, "workspace_lease_owner_mismatch"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "someone-else", host_admission_from=config)
            with self.assertRaisesRegex(WorkspaceError, "prepare_nothing_requested"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner")
            WORKSPACE.update_lease(self.lanes, "worker-a", "fixture-owner", "release")
            with self.assertRaisesRegex(WorkspaceError, "workspace_lease_not_active"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            self.create("worker-t", owner="kagiroi-task:fixture")
            with self.assertRaisesRegex(WorkspaceError, "prepare_task_lane_forbidden"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-t", "kagiroi-task:fixture",
                                            host_admission_from=config)

    # #290: the lane lock, the destination directory chain,
    # the order of checks and the repairs of the readiness diagnosis.

    def test_p2_4_prepare_rechecks_the_lease_under_the_lane_lock(self):
        self.home()
        config = self.shared_admission(self.root / "inputs/host-admission.json")
        lane = Path(self.create("worker-a")["workspace"])
        read = WORKSPACE.read_portable_host_admission
        def released_while_reading(path, home):
            WORKSPACE.update_lease(self.lanes, "worker-a", "fixture-owner", "release")
            return read(path, home)
        with mock.patch.object(WORKSPACE, "read_portable_host_admission", side_effect=released_while_reading):
            with self.assertRaisesRegex(WorkspaceError, "workspace_lease_"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
        self.assertFalse(os.path.lexists(lane / WORKSPACE.HOST_ADMISSION_CONFIG))
        self.assertNotIn("host_admission", json.loads((lane / WORKSPACE.MANIFEST).read_text()).get(
            "host_admission", {}).get("placed_by", ""))

    def test_p2_4_lease_updates_wait_for_the_lane_lock(self):
        import fcntl
        import threading
        lane = Path(self.create("worker-a")["workspace"])
        # The lane lock is the lane's .git/kagiroi directory itself (no new file).
        self.assertEqual(WORKSPACE.LANE_LOCK, Path(".git/kagiroi"))
        listing = sorted(os.listdir(lane / ".git/kagiroi"))
        fd = os.open(lane / ".git/kagiroi", os.O_RDONLY | os.O_DIRECTORY)
        fcntl.flock(fd, fcntl.LOCK_EX)
        done = threading.Event()
        worker = threading.Thread(target=lambda: (WORKSPACE.update_lease(
            self.lanes, "worker-a", "fixture-owner", "renew", 24), done.set()))
        worker.start()
        try:
            self.assertFalse(done.wait(0.1), "a lease update ran while the lane lock was held")
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)
            worker.join(10)
        self.assertTrue(done.is_set())
        self.assertEqual(WORKSPACE.read_lease(lane, "worker-a")["generation"], 2)
        self.assertEqual(sorted(os.listdir(lane / ".git/kagiroi")), listing)

    def test_p1_1_symlinked_kagiroi_directory_is_refused_and_its_target_unchanged(self):
        self.home()
        config = self.shared_admission(self.root / "inputs/host-admission.json")
        lane = Path(self.create("worker-a")["workspace"])
        outside = self.root / "outside-kagiroi"
        shutil.copytree(lane / ".git/kagiroi", outside)
        before = sorted(os.listdir(outside))
        with self.subTest("a symlink present before the run is refused by the status check"):
            saved = self.root / "saved-kagiroi"
            os.rename(lane / ".git/kagiroi", saved)
            (lane / ".git/kagiroi").symlink_to(outside)
            with self.assertRaisesRegex(WorkspaceError, "symlink|directory"):
                WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
            (lane / ".git/kagiroi").unlink()
            os.rename(saved, lane / ".git/kagiroi")
        with self.subTest("a swap after the status check is refused at the directory FD"):
            read = WORKSPACE.read_portable_host_admission
            def swapped_while_reading(path, home):
                saved = self.root / "saved-kagiroi-2"
                os.rename(lane / ".git/kagiroi", saved)
                (lane / ".git/kagiroi").symlink_to(outside)
                return read(path, home)
            with mock.patch.object(WORKSPACE, "read_portable_host_admission", side_effect=swapped_while_reading):
                with self.assertRaisesRegex(WorkspaceError, "directory"):
                    WORKSPACE.prepare_workspace(self.lanes, "worker-a", "fixture-owner", host_admission_from=config)
        self.assertEqual(sorted(os.listdir(outside)), before)
        self.assertFalse(os.path.lexists(outside / "host-admission.json"))

if __name__ == "__main__":
    unittest.main()
