#!/usr/bin/env python3
"""Real Git/filesystem regressions for the reference-derived storage lifecycle."""

import errno
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "kagiroi_storage_lifecycle.py"
SPEC = importlib.util.spec_from_file_location("storage_lifecycle", SCRIPT)
LIFECYCLE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(LIFECYCLE)
WORKSPACE = LIFECYCLE.WORKSPACE
DRIVE_FSYNC = LIFECYCLE.full_fsync
DAY = 86400
# The pin a gate seed's claim leaves in a lane (#239 #259), as its producer
# names it: the tests do not take it from the helper (§32.5, P3-A).
SEED_CLAIM_PIN = Path(".git/kagiroi/gate-seed-claims.v1.json")
# The process inventory the helper runs as a child process (its cwd scan).
# Where it is absent (a Linux host without it), what needs it is skipped,
# typed, at the point that needs it; nothing else is relaxed.
LSOF = Path("/usr/sbin/lsof")


def require_process_inventory(test):
    if not LSOF.is_file():
        test.skipTest("process_inventory_unavailable: %s is absent" % LSOF)
POLICY = {"hot_days": 3, "hot_sessions": 1, "cargo_stale_days": 7, "workspace_idle_days": 7}


def age(path, days):
    stamp = time.time() - days * DAY
    for parent, directories, files in os.walk(path):
        for name in directories + files:
            os.utime(os.path.join(parent, name), (stamp, stamp), follow_symlinks=False)
    os.utime(path, (stamp, stamp))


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
    global SOURCE_TEMPLATE
    template = tempfile.TemporaryDirectory(prefix="kagiroi-storage-lifecycle-template-")
    unittest.addModuleCleanup(template.cleanup)
    SOURCE_TEMPLATE = source = Path(template.name).resolve() / "source"
    (source / "docs").mkdir(parents=True)
    WORKSPACE.git(source, "init", "--quiet", "--template=")
    with (source / ".git/config").open("a") as config:
        config.write("[user]\n\tname = Lifecycle Fixture\n\temail = fixture@example.invalid\n")
    (source / ".gitignore").write_text("/out/\n__pycache__/\n/.agents/\n")
    (source / "docs/plan.md").write_text(
        "evidence: out/review/referenced-session/\n"
        "raw: out/review/exact-session/products/kernel.elf.\n")
    WORKSPACE.git(source, "add", ".gitignore", "docs/plan.md")
    WORKSPACE.git(source, "commit", "--quiet", "-m",
                  "fixture\n\nsee out/review/commit-session/result.json")


class StorageLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="kagiroi-storage-lifecycle-test-")
        self.root = Path(self.temporary.name).resolve()
        self.source = self.root / "source"
        shutil.copytree(SOURCE_TEMPLATE, self.source)
        self.lanes = self.root / "parallel"
        self.bulk = mock.patch.object(LIFECYCLE, "BULK_MIN_BYTES", 4096)
        self.bulk.start()
        # Emptying the drive's cache for each journal line tells these cases
        # nothing; the case on that durability puts the real call back.
        self.sync = mock.patch.object(LIFECYCLE, "full_fsync", os.fsync)
        self.sync.start()

    def tearDown(self):
        self.sync.stop()
        self.bulk.stop()
        self.temporary.cleanup()

    def session(self, name, days, payload=b"kernel-image" * 1024, leaf="products/kernel.elf"):
        path = self.source / "out/review" / name / leaf
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(payload)
        os.chmod(path, 0o640)
        (self.source / "out/review" / name / "result.json").write_text("{}")
        age(self.source / "out/review" / name, days)
        return path

    def plan(self, **options):
        # The newest session is always the hot keeper; keep fixtures' cold
        # sessions out of that slot.
        if not (self.source / "out/review/current-session").exists():
            self.session("current-session", 0)
        options.setdefault("cwds", set())
        return LIFECYCLE.build_plan(self.source, dict(POLICY), **options)

    def write_plan(self, plan, name="plan"):
        directory = self.source / "out/run/storage-lifecycle" / name
        directory.mkdir(parents=True)
        LIFECYCLE.write_json(directory / "plan.json", plan)
        raw = (directory / "plan.json").read_bytes()
        return directory / "plan.json", hashlib.sha256(raw).hexdigest()

    def apply(self, plan, kinds, name="apply", **options):
        path, digest = self.write_plan(plan, "plan-" + name)
        options.setdefault("cwds", set())
        return LIFECYCLE.apply_plan(self.source, path, digest, kinds,
                                    self.source / "out/run/storage-lifecycle" / name, **options)

    def kinds(self, plan):
        return {(item["kind"], item["relative_path"]) for item in plan["actions"]}

    def test_retention_is_derived_from_repository_commit_and_artifact_references(self):
        self.session("referenced-session", 10)
        self.session("exact-session", 10)
        self.session("commit-session", 10)
        self.session("orphan-session", 10)
        self.session("cited-by-artifact", 10)
        (self.source / "out/review/referenced-session/note.json").write_text(
            '{"baseline": "out/review/cited-by-artifact/result.json"}')
        age(self.source / "out/review/referenced-session", 10)
        self.session("gtk-metal-selection68-session", 10)
        self.session("hot-session", 0)
        self.session("cited-by-run", 10)
        self.session("excluded-session", 10)
        self.session("recent-session", 1)
        manifest = self.source / "out/run/bounded-storage-v1/op/manifest.json"
        manifest.parent.mkdir(parents=True)
        manifest.write_text('{"original": "out/review/cited-by-run/products/kernel.elf"}')
        plan = self.plan(excluded=[self.source / "out/review/excluded-session"])
        self.assertIn(("review_bulk_compress", "out/review/cited-by-run/products/kernel.elf"),
                      self.kinds(plan))
        kinds = self.kinds(plan)
        self.assertIn(("review_bulk_compress", "out/review/referenced-session/products/kernel.elf"), kinds)
        self.assertIn(("review_bulk_compress", "out/review/commit-session/products/kernel.elf"), kinds)
        self.assertIn(("review_bulk_compress", "out/review/cited-by-artifact/products/kernel.elf"), kinds)
        self.assertIn(("review_session_retire", "out/review/orphan-session"), kinds)
        self.assertNotIn("out/review/exact-session/products/kernel.elf",
                         {path for _, path in kinds})
        reasons = {Path(item["path"]).name: item["reason"] for item in plan["keeps"]}
        self.assertEqual(reasons["kernel.elf"], "exact_repository_reference_raw")
        self.assertEqual(reasons["gtk-metal-selection68-session"], "protected_keeper")
        self.assertIn(reasons["hot-session"], {"hot_newest_sessions", "hot_recent_mtime"})
        self.assertEqual((reasons["recent-session"], reasons["excluded-session"]),
                         ("hot_recent_mtime", "excluded_by_argv"))
        self.assertFalse(plan["deletion_performed"])
        self.assertFalse(plan["acceptance_eligible"])
        self.assertFalse(plan["release_proof"])

    def test_artifact_references_select_review_sessions_but_do_not_gate_each_compression(self):
        review = self.session("artifact-only", 10)
        receipt = self.source / "out/run/build-broker/receipt.json"
        receipt.parent.mkdir(parents=True)
        receipt.write_text(json.dumps({"path": str(review.relative_to(self.source))}))
        old = self.source / "out/run" / ("fixture-" + "a" * 64)
        old.mkdir()
        (old / "image.bin").write_bytes(b"x" * 8192)
        age(old, 10)
        (old.parent / ("fixture-" + "b" * 64)).mkdir()
        review_plan = self.plan(kinds=["review_bulk_compress"])
        self.assertEqual(review_plan["reference_counts"]["artifact"], 1)
        with mock.patch.object(LIFECYCLE, "collect_references", side_effect=AssertionError("artifact scan")):
            run_plan = self.plan(kinds=["run_bulk_compress"])
            for name, plan in (("review", review_plan), ("run", run_plan)):
                result = self.apply(plan, [name + "_bulk_compress"], name=name)
                self.assertEqual((result["applied"], result["kept"]), (1, 0))
        self.assertTrue(receipt.is_file())
        self.assertFalse(review.exists() or (old / "image.bin").exists())

    def test_retirement_still_rechecks_artifact_references_after_the_plan(self):
        path = self.session("orphan-session", 10)
        plan = self.plan(kinds=["review_session_retire"])
        self.session("new-reference", 0, b"out/review/orphan-session/", leaf="note.txt")
        result = self.apply(plan, ["review_session_retire"])
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertTrue(path.is_file())

    def test_standard_entry_install_root_is_never_planned(self):
        # The installed kagiroi-broker and its lock (xtask/support/broker-entry.v1.json)
        # sit outside every reclaim kind, even when old and large.
        contract = json.loads((SCRIPT.parent.parent / "xtask/support/broker-entry.v1.json").read_text())
        entry = self.source / contract["entry"]
        entry.parent.mkdir(parents=True)
        entry.write_bytes(b"\x7fELF" + b"x" * 65536)
        (self.source / contract["lock"]).write_text("{}")
        for profile in ("release", "debug"):
            stale = self.source / "out/cargo" / profile / ".fingerprint/kagiroi_broker-0123456789abcdef"
            stale.mkdir(parents=True)
            (stale / "bin-kagiroi-broker").write_text("x")
        self.session("old-session", 30)
        age(self.source / "out", 60)
        plan = self.plan()
        self.assertTrue(plan["actions"])
        install_root = (self.source / contract["install_root"]).resolve()
        for item in plan["actions"]:
            for raw in [item["path"], *item.get("paths", [])]:
                path = Path(raw).resolve()
                self.assertFalse(path == install_root or install_root in path.parents, item)

    def test_compress_apply_is_lossless_deduplicated_and_restorable(self):
        first = self.session("referenced-session", 10)
        second = self.session("commit-session", 10)
        original = first.read_bytes()
        mtime = first.stat().st_mtime_ns
        plan = self.plan()
        result = self.apply(plan, ["review_bulk_compress"])
        self.assertEqual(result["applied"], 2)
        self.assertFalse(result["acceptance_eligible"])
        self.assertFalse(first.exists() or second.exists())
        objects = list((self.source / LIFECYCLE.COLD_ROOT / "objects").rglob("*.gz"))
        self.assertEqual(len(objects), 1)
        stub = first.with_name(first.name + LIFECYCLE.STUB_SUFFIX)
        record = json.loads(stub.read_text())
        self.assertEqual(record["original_sha256"], hashlib.sha256(original).hexdigest())
        self.assertFalse(record["release_proof"])
        restored = LIFECYCLE.restore(self.source, stub)
        self.assertEqual(first.read_bytes(), original)
        self.assertEqual(first.stat().st_mode & 0o777, 0o640)
        self.assertEqual(first.stat().st_mtime_ns, mtime)
        self.assertFalse(stub.exists())
        self.assertEqual(restored["role"], "fresh_materialization")
        second.write_bytes(b"unrelated present file")
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "restore_target"):
            LIFECYCLE.restore(self.source, second.with_name(second.name + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(second.read_bytes(), b"unrelated present file")

    def embedded_session(self, name, kernel_first=False, corrupt=False):
        rootfs = os.urandom(96 * 1024)
        embedded = bytearray(rootfs)
        if corrupt:
            embedded[-1] ^= 0xFF
        images = {"products/kernel.elf": os.urandom(5000) + bytes(embedded) + os.urandom(7000),
                  "products/kernel.bin": os.urandom(3000) + bytes(embedded) + os.urandom(2000)}
        leaves = ["products/kernel.elf", "products/kernel.bin", "inputs/rootfs.cpio"]
        if not kernel_first:
            leaves = leaves[2:] + leaves[:2]
        for leaf in leaves:
            self.session(name, 10, images.get(leaf, rootfs), leaf)
        return rootfs, images

    def test_producer_recorded_rootfs_in_another_session_is_a_verified_base(self):
        for compacted_first in (False, True):
            with self.subTest(compacted_first=compacted_first):
                import shutil
                for leftover in (self.source / "out/review", self.source / LIFECYCLE.COLD_ROOT):
                    if leftover.exists():
                        shutil.rmtree(leftover)
                rootfs = os.urandom(96 * 1024)
                shared = self.session("commit-session", 10, rootfs, "inputs/rootfs.cpio")
                if compacted_first:
                    self.apply(self.plan(), ["review_bulk_compress"], name="first-%d" % compacted_first)
                    self.assertFalse(shared.exists())
                image = os.urandom(4000) + rootfs + os.urandom(4000)
                kernel = self.session("referenced-session", 10, image, "products/build01/kernel.elf")
                (kernel.parent / "build-producer.json").write_text(json.dumps({"gtk_rootfs": {
                    "path": str(shared), "sha256": "sha256:" + hashlib.sha256(rootfs).hexdigest(),
                    "identity": {"size": len(rootfs)}}}))
                age(self.source / "out/review/referenced-session", 10)
                plan = self.plan()
                self.apply(plan, ["review_bulk_compress"], name="second-%d" % compacted_first)
                stub = kernel.with_name(kernel.name + LIFECYCLE.STUB_SUFFIX)
                segments = json.loads(stub.read_text())["segments"]
                self.assertEqual([x["role"] for x in segments], ["content", "embedded_base", "content"])
                LIFECYCLE.restore(self.source, stub)
                self.assertEqual(kernel.read_bytes(), image)

    def test_partial_embedded_match_falls_back_to_whole_file_object(self):
        _, images = self.embedded_session("referenced-session", corrupt=True)
        self.apply(self.plan(), ["review_bulk_compress"])
        root = self.source / "out/review/referenced-session"
        for leaf, payload in images.items():
            stub = root / (leaf + LIFECYCLE.STUB_SUFFIX)
            self.assertEqual([s["role"] for s in json.loads(stub.read_text())["segments"]],
                             ["content"])
            LIFECYCLE.restore(self.source, stub)
            self.assertEqual((root / leaf).read_bytes(), payload)

    def test_identity_change_after_plan_keeps_original(self):
        path = self.session("referenced-session", 10)
        plan = self.plan()
        path.write_bytes(b"changed" * 2048)
        result = self.apply(plan, ["review_bulk_compress"])
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertEqual(path.read_bytes(), b"changed" * 2048)
        self.assertFalse(path.with_name(path.name + LIFECYCLE.STUB_SUFFIX).exists())

    def test_apply_requires_plan_digest_unapproved_kinds_are_untouched(self):
        self.session("referenced-session", 10)
        orphan = self.session("orphan-session", 10)
        plan = self.plan()
        path, digest = self.write_plan(plan, "bound")
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "plan_sha256_mismatch"):
            LIFECYCLE.apply_plan(self.source, path, "0" * 64, ["review_bulk_compress"],
                                 self.source / "out/run/x", cwds=set())
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "plan_stale_replan"):
            LIFECYCLE.apply_plan(self.source, path, digest, ["review_bulk_compress"],
                                 self.source / "out/run/y", cwds=set(),
                                 now=plan["created_at_unix"] + LIFECYCLE.MAX_PLAN_AGE_SECONDS + 1)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "kinds_required"):
            LIFECYCLE.apply_plan(self.source, path, digest, [], self.source / "out/run/z",
                                 cwds=set())
        self.apply(plan, ["review_bulk_compress"])
        self.assertTrue(orphan.exists())

    def cargo_unit(self, profile, name, unit_hash, days):
        fingerprint = profile / ".fingerprint" / (name + "-" + unit_hash)
        fingerprint.mkdir(parents=True)
        (fingerprint / ("lib-" + name)).write_text(unit_hash)
        (profile / "deps").mkdir(exist_ok=True)
        dep = profile / "deps" / ("lib" + name + "-" + unit_hash + ".rlib")
        dep.write_bytes(b"x" * 8192)
        build = profile / "build" / (name + "-" + unit_hash)
        build.mkdir(parents=True)
        for path in (fingerprint, dep, build):
            age(path, days) if path.is_dir() else os.utime(path, (time.time() - days * DAY,) * 2)
        return fingerprint, dep, build

    def test_cargo_keeps_newest_and_recent_variants_and_skips_active_broker(self):
        profile = self.source / "out/cargo/aarch64-unknown-none/dev-fast"
        old = self.cargo_unit(profile, "ioos", "0" * 16, 30)
        recent = self.cargo_unit(profile, "ioos", "1" * 16, 2)
        newest = self.cargo_unit(profile, "ioos", "2" * 16, 1)
        only = self.cargo_unit(profile, "abi", "3" * 16, 60)
        incremental = profile / "incremental"
        for suffix, days in (("aaaaaaaaaaaaa", 40), ("bbbbbbbbbbbbb", 0)):
            (incremental / ("ioos-" + suffix) / "s-session").mkdir(parents=True)
            age(incremental / ("ioos-" + suffix), days)
        plan = self.plan()
        cargo = [item for item in plan["actions"] if item["kind"] == "cargo_stale_variant"]
        self.assertEqual({item["unit_hash"] for item in cargo}, {"0" * 16, None})
        self.apply(plan, ["cargo_stale_variant"])
        for path in old + (incremental / "ioos-aaaaaaaaaaaaa",):
            self.assertFalse(path.exists(), path)
        for path in recent + newest + only + (incremental / "ioos-bbbbbbbbbbbbb",):
            self.assertTrue(path.exists(), path)
        broker = self.source / ".git/kagiroi/build-broker"
        broker.mkdir(parents=True, exist_ok=True)
        (broker / "active.json").write_text("{}")
        self.cargo_unit(profile, "ioos", "4" * 16, 30)
        plan = self.plan()
        self.assertFalse([i for i in plan["actions"] if i["kind"] == "cargo_stale_variant"])
        self.assertIn("broker_active", {item["reason"] for item in plan["keeps"]})

    def test_cargo_reclaim_inside_its_own_broker_flight_but_not_beside_another(self):
        profile = self.source / "out/cargo/debug"
        old = self.cargo_unit(profile, "xtask", "5" * 16, 30)
        self.cargo_unit(profile, "xtask", "6" * 16, 1)
        broker = self.source / ".git/kagiroi/build-broker"
        broker.mkdir(parents=True)
        action = "a" * 64
        own = {"schema": LIFECYCLE.BROKER_ACTIVE_SCHEMA, "pid": os.getpid(),
               "action_id": action, "execution_class": "authority-free-local-diagnostic"}
        env = {LIFECYCLE.BROKER_ACTION_ENV: "sha256:" + action}
        # Another flight (or a forged record) keeps every Cargo variant.
        for record, environment in (
                ({**own, "action_id": "b" * 64}, env),
                ({**own, "execution_class": "qemu-guest-contained"}, env),
                ({**own, "pid": 1}, env),
                ({**own, "schema": "kagiroi.build_flight_broker.active.v1"}, env),
                (own, {}),
                ([own], env)):
            (broker / "active.json").write_text(json.dumps(record))
            with mock.patch.dict(os.environ, environment, clear=False):
                if not environment:
                    os.environ.pop(LIFECYCLE.BROKER_ACTION_ENV, None)
                plan = self.plan()
            self.assertFalse(
                [i for i in plan["actions"] if i["kind"] == "cargo_stale_variant"], record)
        # The flight running this process is the checkout's only build.
        (broker / "active.json").write_text(json.dumps(own))
        with mock.patch.dict(os.environ, env):
            plan = self.plan()
            self.assertEqual(
                {i["unit_hash"] for i in plan["actions"] if i["kind"] == "cargo_stale_variant"},
                {"5" * 16})
            self.apply(plan, ["cargo_stale_variant"])
        for path in old:
            self.assertFalse(path.exists(), path)

    def lane(self, name, release=True, **options):
        record = WORKSPACE.create_workspace(self.source, self.lanes, name, owner="session-a",
                                            ttl_hours=1, copy_rootfs=False, **options)
        lane = Path(record["workspace"])
        (lane / "out/cargo/debug").mkdir(parents=True)
        (lane / "out/cargo/debug/blob").write_bytes(b"c" * 8192)
        if release:
            WORKSPACE.update_lease(self.lanes, name, "session-a", "release")
        return lane

    def test_released_cargo_targets_only_the_owner_and_is_repeatable(self):
        lane = self.lane("closed")
        peer = self.lane("peer")
        def reclaim(tag, owner="session-a"):
            return LIFECYCLE.reclaim_released_cargo(self.source, lane, owner,
                                                   self.source / "out/review" / tag)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "lease_mismatch"):
            reclaim("wrong", "other")
        with mock.patch.object(LIFECYCLE, "discover_lanes", side_effect=AssertionError("scanned peers")):
            held = self.source / "out/review/held"
            with mock.patch.object(LIFECYCLE, "process_cwds", return_value={str(lane)}):
                self.assertTrue(reclaim("held")["blocked"])
            self.assertTrue((held / "plan.json").is_file())
            with mock.patch.object(LIFECYCLE, "process_cwds", return_value=set()):
                result = reclaim("done")
                self.assertEqual(result["applied"], 1)
                self.assertFalse(result["blocked"])
                self.assertEqual(reclaim("retry")["applied"], 0)
        self.assertTrue((peer / "out/cargo/debug/blob").is_file())
        self.assertFalse((lane / "out/cargo").exists())

    def test_release_policy_needs_explicit_source_opt_in_and_respects_exclusions(self):
        lane = self.lane("released")
        def enable(on_release, excluded=()):
            return LIFECYCLE.enable_auto(self.source, POLICY, self.lanes, excluded, 30, 1, 1, 1024,
                                         kinds=["workspace_cargo_drop"], reclaim_cargo_on_release=on_release)
        def reclaim():
            return LIFECYCLE.reclaim_released_cargo(self.source, lane, "session-a",
                                                    self.source / "out/review/on-release", from_policy=True)
        enable(False)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "policy_disabled"):
            reclaim()
        config = enable(True, [lane / "out/cargo/debug"])
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "excluded"):
            reclaim()
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "reclaim_cargo_on_release"):
            LIFECYCLE.validate_auto_config({**config, "kinds": ["run_bulk_compress"]})
        enable(True)
        with mock.patch.object(LIFECYCLE, "process_cwds", return_value=set()):
            self.assertEqual(reclaim()["applied"], 1)

    def test_workspace_reclaim_requires_released_clean_integrated_lane(self):
        # A bytecode cache is not owner work; ignored private memory is.
        clean = self.lane("clean")
        (clean / "scripts/__pycache__").mkdir(parents=True)
        (clean / "scripts/__pycache__/x.pyc").write_bytes(b"pyc")
        memory = self.lane("memory")
        (memory / ".agents").mkdir()
        (memory / ".agents/memory.md").write_text("ignored but owner-private")
        active = self.lane("active", release=False)
        dirty = self.lane("dirty")
        (dirty / "wip.txt").write_text("owner work")
        unique = self.lane("unique")
        WORKSPACE.git(unique, "-c", "user.name=f", "-c", "user.email=f@example.invalid",
                      "commit", "--quiet", "--allow-empty", "-m", "lane only")
        evidence = self.lane("evidence")
        (evidence / "out/review/s").mkdir(parents=True)
        (evidence / "out/review/s/result.json").write_text("{}")
        occupied = self.lane("occupied")
        plan = self.plan(workspace_root=self.lanes, cwds={str(occupied / "scripts")})
        kinds = {(item["kind"], Path(item.get("workspace", item["path"])).name)
                 for item in plan["actions"]}
        self.assertIn(("workspace_retire", "clean"), kinds)
        for name in ("dirty", "unique", "evidence", "memory"):
            self.assertIn(("workspace_cargo_drop", name), kinds)
        reasons = {Path(item["path"]).name: item["reason"] for item in plan["keeps"]}
        self.assertEqual(reasons["active"], "lease_active")
        self.assertEqual(reasons["occupied"], "process_cwd_inside_workspace")
        self.apply(plan, ["workspace_retire", "workspace_cargo_drop"])
        self.assertFalse(clean.exists())
        for lane in (dirty, unique, evidence, memory):
            self.assertTrue((lane / ".git").is_dir())
            self.assertFalse((lane / "out/cargo").exists())
        self.assertTrue((memory / ".agents/memory.md").exists())
        self.assertEqual((dirty / "wip.txt").read_text(), "owner work")
        self.assertTrue((evidence / "out/review/s/result.json").exists())
        self.assertTrue((active / "out/cargo/debug/blob").exists())

    def test_a_workspace_changed_after_the_plan_is_kept(self):
        dirty, cold, entered = (self.lane(name) for name in ("dirty", "cold", "entered"))
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_retire"])
        self.assertEqual({(a["kind"], a["path"]) for a in plan["actions"]},
                         {("workspace_retire", str(lane)) for lane in (dirty, cold, entered)})
        (dirty / "late.txt").write_text("owner work after plan")
        restore_object = cold / LIFECYCLE.COLD_ROOT / "objects/aa" / ("a" * 64 + ".gz")
        restore_object.parent.mkdir(parents=True)
        restore_object.write_bytes(b"object of another checkout")
        # The process inventory is read again at apply.
        with mock.patch.object(LIFECYCLE, "process_cwds", return_value={str(entered)}):
            result = self.apply(plan, ["workspace_retire"], cwds=None)
        self.assertEqual((result["applied"], result["kept"]), (0, 3))
        self.assertEqual((dirty / "late.txt").read_text(), "owner work after plan")
        self.assertTrue(restore_object.exists())
        self.assertTrue((entered / "out/cargo/debug/blob").exists())

    def test_lanes_created_from_lanes_and_sibling_lanes_are_found_by_manifest(self):
        parent = self.lane("parent")
        record = WORKSPACE.create_workspace(parent, self.lanes / "parallel-parent", "child",
                                            owner="session-b", ttl_hours=1, copy_rootfs=False)
        child = Path(record["workspace"])
        # On APFS the child starts with clones of the parent's Cargo output.
        (child / "out/cargo/debug").mkdir(parents=True, exist_ok=True)
        (child / "out/cargo/debug/blob").write_bytes(b"c" * 8192)
        WORKSPACE.update_lease(self.lanes / "parallel-parent", "child", "session-b", "release")
        record = WORKSPACE.create_workspace(self.source, self.root, "sibling",
                                            owner="session-c", ttl_hours=1, copy_rootfs=False)
        sibling = Path(record["workspace"])
        (sibling / "out/cargo/debug").mkdir(parents=True)
        WORKSPACE.update_lease(self.root, "sibling", "session-c", "release")
        # A manifest that names an unrelated repository is not a lane of this source.
        foreign = self.root / "parallel-other/foreign"
        (foreign / ".git/kagiroi").mkdir(parents=True)
        (foreign / "out/cargo").mkdir(parents=True)
        (foreign / WORKSPACE.MANIFEST).write_text(json.dumps({
            "schema": WORKSPACE.SCHEMA, "workspace": str(foreign),
            "source_repository": str(self.root / "unrelated")}))
        lanes = LIFECYCLE.discover_lanes(self.source, self.lanes)
        self.assertEqual(set(lanes), {parent, child, sibling})
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_cargo_drop"])
        self.assertEqual({Path(a["workspace"]).name for a in plan["actions"]},
                         {"parent", "child", "sibling"})
        self.apply(plan, ["workspace_cargo_drop"])
        for lane in (parent, child, sibling):
            self.assertFalse((lane / "out/cargo").exists())
            self.assertTrue((lane / ".git").is_dir())
        self.assertTrue((foreign / "out/cargo").is_dir())

    def test_closed_lane_outputs_are_dropped_but_source_git_and_evidence_stay(self):
        lane = self.lane("closed")
        active = self.lane("open", release=False)
        for root in (lane, active):
            for relative in ("out/images/uefi-aarch64.img", "target/uefi-aarch64.img",
                             "out/uefi-aarch64.img", "out/swiftpm/build/x.o",
                             "out/cargo-recovery-orchestrator/debug/blob"):
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                (root / relative).write_bytes(b"o" * 8192)
        (lane / "target/screendump").mkdir(parents=True)
        (lane / "out/review/s").mkdir(parents=True)
        (lane / "out/review/s/result.json").write_text("{}")
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_output_drop"])
        self.assertEqual([Path(a["workspace"]).name for a in plan["actions"]], ["closed"])
        result = self.apply(plan, ["workspace_output_drop"])
        self.assertEqual(result["applied"], 1)
        for relative in ("out/images", "target/uefi-aarch64.img", "out/uefi-aarch64.img",
                         "out/swiftpm", "out/cargo-recovery-orchestrator"):
            self.assertFalse((lane / relative).exists(), relative)
            self.assertTrue((active / relative).exists(), relative)
        self.assertTrue((lane / "target/screendump").is_dir())
        self.assertTrue((lane / "out/review/s/result.json").exists())
        self.assertTrue((lane / "out/cargo/debug/blob").exists())
        self.assertTrue((lane / "docs/plan.md").is_file())

    # Moving every checkout to another volume and leaving the old parent as a
    # symlink (2026-11-28) gave one directory two spellings: what was recorded
    # before names the link, what is resolved now names the directory.
    def moved(self):
        """The old spelling of this fixture's root."""
        alias = self.root.with_name(self.root.name + "-before-the-move")
        alias.symlink_to(self.root, target_is_directory=True)
        self.addCleanup(alias.unlink)
        return alias

    def record_before_move(self, lane, alias, **overrides):
        path = lane / WORKSPACE.MANIFEST
        manifest = json.loads(path.read_text())
        manifest["workspace"] = str(alias / lane.relative_to(self.root))
        manifest["source_repository"] = str(alias / "source")
        manifest.update(overrides)
        path.write_text(json.dumps(manifest))

    def auto_with_root(self, root):
        self.enable()
        path = self.source / LIFECYCLE.AUTO_DIR / "auto.json"
        config = json.loads(path.read_text())
        path.write_text(json.dumps(dict(config, workspace_root=str(root))))
        return path

    def test_a_moved_root_keeps_lanes_in_use_and_excluded_lanes(self):
        alias = self.moved()
        used, held, free = (self.lane(name) for name in ("used", "held", "free"))
        for lane in (used, held, free):
            self.record_before_move(lane, alias)
        # Processes and exclusions are resolved paths; the old root spelling
        # must not slip a lane past either of them.
        plan = LIFECYCLE.build_plan(self.source, dict(POLICY), alias / "parallel",
                                    [alias / "parallel/held"], cwds={str(used / "docs")},
                                    kinds=["workspace_cargo_drop"])
        self.assertEqual([a["path"] for a in plan["actions"]], [str(free / "out/cargo")])
        self.assertEqual({(k["path"], k["reason"]) for k in plan["keeps"]},
                         {(str(used), "process_cwd_inside_workspace"),
                          (str(held), "excluded_by_argv")})

    def test_a_copied_or_linked_lane_is_not_the_lane_its_manifest_names(self):
        alias = self.moved()
        lane = self.lane("original")
        self.record_before_move(lane, alias)
        copied = self.lanes / "copied"
        shutil.copytree(lane, copied)
        linked = self.lanes / "linked"
        linked.symlink_to(lane, target_is_directory=True)
        plan = self.plan(workspace_root=alias / "parallel", kinds=["workspace_cargo_drop"])
        self.assertEqual([a["path"] for a in plan["actions"]], [str(lane / "out/cargo")])
        self.assertIsNone(LIFECYCLE.lane_manifest(copied))
        for recorded in (str(copied), str(linked), str(self.root / "gone/original"), "original",
                         "", "\0", "/a\0b/original", None, 1):
            self.assertFalse(LIFECYCLE.names_checkout(recorded, lane), recorded)
        # A lane that only names itself through its own name's link is elsewhere.
        self.record_before_move(lane, alias, workspace=str(linked))
        self.assertIsNone(LIFECYCLE.lane_manifest(lane))

    def test_a_stub_written_before_a_move_still_protects_and_restores_its_object(self):
        alias = self.moved()
        rootfs = self.lane("closed") / "dist/compat/rootfs.cpio"
        content = os.urandom(8192)
        rootfs.parent.mkdir(parents=True)
        rootfs.write_bytes(content)
        done = self.apply(self.plan(workspace_root=self.lanes, kinds=["workspace_bulk_compress"]),
                          ["workspace_bulk_compress"])
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        stub = rootfs.with_name(rootfs.name + LIFECYCLE.STUB_SUFFIX)
        record = json.loads(stub.read_text())
        self.assertEqual(record["cold_source"], str(self.source))
        # The spelling such a stub has on disk: its source by the old path.
        stub.write_text(json.dumps(dict(record, cold_source=str(alias / "source"))))
        config = self.auto_with_root(alias / "parallel")
        for root in (None, self.lanes):
            found = LIFECYCLE.cold_stub_map(self.source, root)["stubs"]
            names = [Path(segment["object"]).name for segment in record["segments"]]
            self.assertEqual([[s["path"] for s in found[name]] for name in names], [[str(stub)]])
        config.unlink()
        LIFECYCLE.restore(rootfs.parents[2], stub)
        self.assertEqual(rootfs.read_bytes(), content)

    def apply_as(self, source, plan, kinds, name):
        directory = source / "out/run/storage-lifecycle" / ("plan-" + name)
        directory.mkdir(parents=True)
        LIFECYCLE.write_json(directory / "plan.json", plan)
        digest = hashlib.sha256((directory / "plan.json").read_bytes()).hexdigest()
        return LIFECYCLE.apply_plan(source, directory / "plan.json", digest, kinds,
                                    source / "out/run/storage-lifecycle" / name, cwds=set())

    def test_excluded_path_inside_or_containing_an_output_is_never_deleted(self):
        lane = self.lane("closed")
        for relative in ("out/images/uefi.img", "out/swiftpm/build/x.o",
                         "out/cargo-recovery-orchestrator/debug/blob"):
            (lane / relative).parent.mkdir(parents=True, exist_ok=True)
            (lane / relative).write_bytes(b"o" * 8192)
        protected = [lane / "out/images", lane / "out/swiftpm/build/x.o"]
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_output_drop"],
                         excluded=[str(p) for p in protected])
        [item] = plan["actions"]
        self.assertEqual(item["paths"], [str(lane / "out/cargo-recovery-orchestrator")])
        self.apply(plan, ["workspace_output_drop"])
        self.assertTrue((lane / "out/images/uefi.img").exists())
        self.assertTrue((lane / "out/swiftpm/build/x.o").exists())
        self.assertFalse((lane / "out/cargo-recovery-orchestrator").exists())
        # A plan whose own exclusions cover a target is refused at apply.
        (lane / "out/cargo-recovery-orchestrator").mkdir(parents=True)
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_output_drop"])
        plan["excluded"] = [str(lane / "out/images/uefi.img")]
        result = self.apply(plan, ["workspace_output_drop"], name="apply-excluded")
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertTrue((lane / "out/images/uefi.img").exists())

    def test_unrelated_repository_under_the_source_is_not_a_linked_worktree(self):
        foreign = self.source / "vendor/foreign"
        foreign.mkdir(parents=True)
        WORKSPACE.git(foreign, "init", "--quiet", "--template=")
        WORKSPACE.git(foreign, "-c", "user.name=f", "-c", "user.email=f@example.invalid",
                      "commit", "--quiet", "--allow-empty", "-m", "foreign")
        record = WORKSPACE.create_workspace(foreign, self.root / "parallel-foreign",
                                            "foreign-lane", owner="other", ttl_hours=1,
                                            copy_rootfs=False)
        foreign_lane = Path(record["workspace"])
        (foreign_lane / "out/images").mkdir(parents=True)
        (foreign_lane / "out/images/uefi.img").write_bytes(b"o" * 8192)
        WORKSPACE.update_lease(self.root / "parallel-foreign", "foreign-lane", "other", "release")
        worktree = self.source / ".claude/worktrees/wt"
        WORKSPACE.git(self.source, "worktree", "add", "--quiet", "-b", "wt", str(worktree))
        record = WORKSPACE.create_workspace(worktree, self.root / "parallel-wt", "wt-lane",
                                            owner="other", ttl_hours=1, copy_rootfs=False)
        worktree_lane = Path(record["workspace"])
        lanes = LIFECYCLE.discover_lanes(self.source, self.lanes)
        self.assertIn(worktree_lane, lanes)
        self.assertNotIn(foreign_lane, lanes)
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_output_drop"])
        self.apply(plan, ["workspace_output_drop"])
        self.assertTrue((foreign_lane / "out/images/uefi.img").exists())

    def test_base_kept_in_another_store_does_not_block_whole_image_compression(self):
        lane = self.lane("own-store")
        rootfs = os.urandom(8192)
        session = lane / "out/review/s"
        (session / "inputs").mkdir(parents=True)
        (session / "inputs/rootfs.cpio").write_bytes(rootfs)
        kernel = session / "products/kernel.elf"
        kernel.parent.mkdir(parents=True)
        kernel.write_bytes(b"head" * 2048 + rootfs + b"tail" * 2048)
        image = kernel.read_bytes()
        # The lane's own lifecycle stored the rootfs in the lane's store first.
        cpio = session / "inputs/rootfs.cpio"
        LIFECYCLE.compress_file(lane, {"path": str(cpio), "bytes": 8192,
                                       "identity": LIFECYCLE.file_identity(os.lstat(cpio))},
                                "lane-own-plan")
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_bulk_compress"])
        self.assertEqual([a["path"] for a in plan["actions"]], [str(kernel)])
        result = self.apply(plan, ["workspace_bulk_compress"])
        self.assertEqual((result["applied"], result["kept"]), (1, 0))
        stub = json.loads(kernel.with_name(kernel.name + LIFECYCLE.STUB_SUFFIX).read_text())
        self.assertEqual([s["role"] for s in stub["segments"]], ["content"])
        LIFECYCLE.restore(lane, kernel.with_name(kernel.name + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(kernel.read_bytes(), image)

    def enable(self, **overrides):
        options = dict(flight_end_interval_secs=3600, flight_end_max_seconds=60,
                       budget_unmet_max_seconds=60, min_free_bytes=1 << 62)
        options.update(overrides)
        return LIFECYCLE.enable_auto(self.source, dict(POLICY), None, [],
                                     options["flight_end_interval_secs"],
                                     options["flight_end_max_seconds"],
                                     options["budget_unmet_max_seconds"], options["min_free_bytes"])

    def test_maintain_is_opt_in_and_runs_only_reversible_kinds(self):
        kernel = self.session("referenced-session", 10)
        orphan = self.session("orphan-session", 10)
        self.session("current-session", 0)
        skipped = LIFECYCLE.maintain(self.source, "flight-end", cwds=set())
        self.assertEqual(skipped["skip_reason"], "auto_disabled")
        self.assertTrue(kernel.exists())
        config = self.enable()
        self.assertEqual(config["kinds"], list(LIFECYCLE.REVERSIBLE_KINDS))
        record = LIFECYCLE.maintain(self.source, "budget-unmet", cwds=set())
        self.assertTrue(record["performed"])
        self.assertFalse(kernel.exists())
        self.assertTrue(kernel.with_name(kernel.name + LIFECYCLE.STUB_SUFFIX).exists())
        self.assertTrue(orphan.exists())
        self.assertEqual(record["deferred_irreversible"]["review_session_retire"]["count"], 1)
        self.assertFalse(record["acceptance_eligible"] or record["release_proof"])
        again = LIFECYCLE.maintain(self.source, "flight-end", cwds=set())
        self.assertEqual(again["skip_reason"], "interval_not_elapsed")
        # The previous run's own plan and journal list the orphan; they are not references.
        second = LIFECYCLE.maintain(self.source, "budget-unmet", cwds=set())
        self.assertTrue(second["performed"])
        self.assertTrue(orphan.exists())
        self.assertEqual(second["deferred_irreversible"]["review_session_retire"]["count"], 1)

    def expire_plan(self, days=7, **options):
        options.setdefault("cwds", set())
        return LIFECYCLE.build_plan(self.source, dict(POLICY, evidence_expire_days=days),
                                    kinds=["evidence_bulk_expire"], **options)

    def test_evidence_expiry_removes_only_old_large_files_and_records_their_digests(self):
        big = b"k" * (2 * LIFECYCLE.EVIDENCE_EXPIRE_MIN_BYTES)
        old = self.session("old-session", 10, payload=big)
        self.session("old-session", 10, payload=b"verdict", leaf="verdict.json")
        self.session("old-session", 10, payload=big, leaf="logs/boot.bin")
        recent = self.session("recent-session", 2, payload=big)
        mixed = self.session("mixed-session", 10, payload=big)
        self.session("mixed-session", 1, payload=b"new", leaf="note.txt")
        cited = self.session("exact-session", 10, payload=big)  # named by docs/plan.md
        keeper = self.session("gtk-metal-selection68-session", 10, payload=big)
        family = self.source / "out/run" / ("vm-capture-v1-" + "a" * 64)
        shared = self.source / "out/run/build-broker"
        for directory in (family, shared):
            (directory / "inputs").mkdir(parents=True)
            (directory / "inputs/kernel.elf").write_bytes(big)
            (directory / "capture.json").write_text("{}")
            age(directory, 10)
        # The kind is examined only when named, and only with its own retention.
        self.assertNotIn("evidence_bulk_expire", self.plan()["evaluated_kinds"])
        for policy, kinds in ((dict(POLICY), ["evidence_bulk_expire"]),
                              (dict(POLICY, evidence_expire_days=0), ["evidence_bulk_expire"]),
                              (dict(POLICY, evidence_expire_days=7), ["cargo_stale_variant"])):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "evidence_expire_needs"):
                LIFECYCLE.build_plan(self.source, policy, kinds=kinds, cwds=set())
        plan = self.expire_plan()
        targets = {item["relative_path"]: sorted(f["relative"] for f in item["files"])
                   for item in plan["actions"]}
        self.assertEqual(targets, {
            "out/review/old-session": ["logs/boot.bin", "products/kernel.elf"],
            "out/run/" + family.name: ["inputs/kernel.elf"]})
        reasons = {os.path.relpath(keep["path"], self.source): keep["reason"] for keep in plan["keeps"]}
        self.assertEqual(reasons["out/review/recent-session"], "written_within_retention")
        self.assertEqual(reasons["out/review/mixed-session"], "written_within_retention")
        self.assertEqual(reasons["out/review/exact-session/products/kernel.elf"],
                         "exact_live_reference_raw")
        self.assertEqual(reasons["out/review/gtk-metal-selection68-session"], "protected_keeper")
        self.assertEqual(reasons["out/run/build-broker"], "protected_or_unowned_run_layout")
        # A planned file that changed since the plan is not the file that was planned.
        changed = self.source / "out/review/old-session/logs/boot.bin"
        before = os.lstat(changed)
        changed.write_bytes(big + b"appended")
        os.utime(changed, ns=(before.st_atime_ns, before.st_mtime_ns))
        digest = hashlib.sha256(big).hexdigest()
        result = self.apply(plan, ["evidence_bulk_expire"], name="expire")
        self.assertEqual((result["applied"], result["kept"]), (2, 0))
        self.assertFalse(old.exists())
        self.assertFalse((family / "inputs/kernel.elf").exists())
        self.assertTrue(changed.exists())
        for kept in (recent, mixed, cited, keeper, shared / "inputs/kernel.elf",
                     self.source / "out/review/old-session/verdict.json", family / "capture.json"):
            self.assertTrue(kept.exists(), kept)
        lines = [json.loads(line) for line in
                 (self.source / "out/review/old-session" / LIFECYCLE.EXPIRED_MANIFEST)
                 .read_text().splitlines()]
        # What will be done is written down before the name is touched.
        self.assertEqual([entry["phase"] for entry in lines], ["intent", "removed"])
        self.assertEqual(lines[0]["private_name"], lines[1]["private_name"])
        record = lines[1:]
        self.assertEqual([(entry["relative_path"], entry["bytes"], entry["sha256"])
                          for entry in record], [("products/kernel.elf", len(big), digest)])
        self.assertFalse(record[0]["acceptance_eligible"] or record[0]["release_proof"])
        # The record of what went neither makes the unit look used nor is evidence itself.
        again = self.expire_plan()
        self.assertEqual({item["relative_path"]: [f["relative"] for f in item["files"]]
                          for item in again["actions"]},
                         {"out/review/old-session": ["logs/boot.bin"]})
        # Written to after the plan: the whole unit is kept.
        (self.source / "out/review/old-session/now.txt").write_text("in use")
        late = self.apply(again, ["evidence_bulk_expire"], name="expire-late")
        self.assertEqual((late["applied"], late["kept"]), (0, 1))
        self.assertTrue(changed.exists())

    def old_unit(self, name="old-session", files=("a.bin", "b.bin")):
        big = b"k" * (2 * LIFECYCLE.EVIDENCE_EXPIRE_MIN_BYTES)
        paths = [self.session(name, 10, payload=big + leaf.encode(), leaf="products/" + leaf)
                 for leaf in files]
        age(self.source / "out/review" / name, 10)
        return paths

    def test_expiry_removes_the_file_it_examined_not_what_the_name_points_to_later(self):
        # Review of #179 (P1): between the examination of a file and its
        # removal the name was resolved again.
        (target,) = self.old_unit(files=("a.bin",))
        plan = self.expire_plan()
        replacement = b"someone else's new file"

        def replace_name(stage, directory_fd, name):
            staged = "incoming"
            descriptor = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600,
                                 dir_fd=directory_fd)
            os.write(descriptor, replacement)
            os.close(descriptor)
            os.replace(staged, name, src_dir_fd=directory_fd, dst_dir_fd=directory_fd)

        with mock.patch.object(LIFECYCLE, "EXPIRE_TEST_HOOK", replace_name):
            result = self.apply(plan, ["evidence_bulk_expire"], name="replaced")
        self.assertEqual(target.read_bytes(), replacement, "the new file is untouched")
        self.assertEqual((result["applied"], result["partial_effect_possible"]), (1, False))
        self.assertFalse((target.parents[1] / LIFECYCLE.EXPIRED_MANIFEST).exists(),
                         "no digest is recorded for a file that was not removed")
        self.assertEqual(sorted(os.listdir(target.parent)), ["a.bin"], "no private name is left")
        journal = [json.loads(line) for line in (
            self.source / "out/run/storage-lifecycle/replaced/journal.jsonl").read_text().splitlines()]
        self.assertEqual((journal[-1]["removed_files"], journal[-1]["kept_changed_since_plan"]), (0, 1))

    def test_expiry_does_not_follow_a_directory_swapped_for_a_link(self):
        (target,) = self.old_unit(files=("a.bin",))
        plan = self.expire_plan()
        outside = self.root / "outside"
        outside.mkdir()
        victim = outside / "a.bin"
        victim.write_bytes(target.read_bytes())
        os.utime(victim, ns=(os.lstat(target).st_atime_ns, os.lstat(target).st_mtime_ns))
        moved = target.parent.with_name("products-moved")
        os.rename(target.parent, moved)
        os.symlink(outside, target.parent)
        age(self.source / "out/review/old-session", 10)
        result = self.apply(plan, ["evidence_bulk_expire"], name="swapped")
        self.assertTrue(victim.exists(), "a file outside the source is never removed")
        self.assertTrue((moved / "a.bin").exists(), "the planned file moved away and is kept")
        self.assertEqual(result["partial_effect_possible"], False)
        # Swapping the unit itself is refused as a whole.
        (second,) = self.old_unit(name="other-session", files=("a.bin",))
        plan = self.expire_plan()
        unit = self.source / "out/review/other-session"
        os.rename(unit, unit.with_name("other-moved"))
        os.symlink(outside, unit)
        swapped = self.apply(plan, ["evidence_bulk_expire"], name="unit-swapped")
        self.assertTrue(victim.exists())
        self.assertTrue((unit.with_name("other-moved") / "products/a.bin").exists())
        self.assertEqual(swapped["partial_effect_possible"], False)

    def test_what_cannot_be_read_is_kept_not_taken_for_old_or_unnamed(self):
        (target,) = self.old_unit(files=("a.bin",))
        recent = self.source / "out/review/old-session/recent"
        recent.mkdir()
        (recent / "progress.txt").write_text("written today")
        os.chmod(recent, 0)
        try:
            plan = self.expire_plan()
            self.assertEqual(plan["actions"], [])
            reasons = {os.path.relpath(keep["path"], self.source): keep["reason"]
                       for keep in plan["keeps"]}
            self.assertEqual(reasons["out/review/old-session"], "unit_unreadable_keep:PermissionError")
        finally:
            os.chmod(recent, 0o700)
        # Readable again and written today: the whole unit is in use.
        self.assertEqual(self.expire_plan()["actions"], [])
        # It becomes unreadable after the plan: the apply keeps it too.
        (recent / "progress.txt").unlink()
        recent.rmdir()
        age(self.source / "out/review/old-session", 10)
        plan = self.expire_plan()
        self.assertEqual(len(plan["actions"]), 1)
        hidden = self.source / "out/review/old-session/hidden"
        hidden.mkdir()
        os.chmod(hidden, 0)
        try:
            kept = self.apply(plan, ["evidence_bulk_expire"], name="unreadable")
        finally:
            os.chmod(hidden, 0o700)
        self.assertEqual((kept["applied"], kept["kept"]), (0, 1))
        self.assertTrue(target.exists())
        # A current document that cannot be read may name the file: no plan at all.
        note = self.source / "docs/untracked-note.md"
        note.write_text("see out/review/old-session/products/a.bin\n")
        os.chmod(note, 0)
        try:
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "live_reference_source_unreadable"):
                self.expire_plan()
        finally:
            os.chmod(note, 0o600)
        with mock.patch.object(LIFECYCLE, "MAX_LIVE_REFERENCE_BYTES", 8):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "live_reference_source_too_large"):
                self.expire_plan()
        hidden.rmdir()
        age(self.source / "out/review/old-session", 10)
        named = self.expire_plan()
        self.assertEqual(named["actions"], [])
        self.assertIn("exact_live_reference_raw", {keep["reason"] for keep in named["keeps"]})

    def test_cold_objects_expire_only_when_every_stub_is_evidence_past_retention(self):
        rootfs = os.urandom(8192)
        lane = self.lane("closed")
        (lane / "dist/compat").mkdir(parents=True)
        (lane / "dist/compat/rootfs.cpio").write_bytes(rootfs)
        old_kernel = lane / "out/review/s/products/kernel.elf"
        new_kernel = lane / "out/review/fresh/products/kernel.elf"
        for kernel, tail in ((old_kernel, b"old"), (new_kernel, b"new")):
            kernel.parent.mkdir(parents=True)
            kernel.write_bytes(b"head" * 2048 + rootfs + tail * 4096)
        age(lane / "out/review/s", 10)
        age(lane / "dist", 10)
        main_file = self.session("referenced-session", 10)
        # An input layout shared by runs is not one run's evidence.
        shared_input = lane / "out/run/builder-input-v1/image.bin"
        shared_input.parent.mkdir(parents=True)
        shared_input.write_bytes(os.urandom(8192))
        age(lane / "out/run", 10)
        plan = self.plan(workspace_root=self.lanes)
        plan["actions"].sort(key=lambda a: not a["path"].endswith(".cpio"))
        for item in plan["actions"]:
            item["bytes"] = 1 << 40 if item["path"].endswith(".cpio") else 1
        done = self.apply(plan, ["workspace_bulk_compress", "review_bulk_compress"], name="compress")
        self.assertEqual((done["applied"], done["kept"]), (5, 0))
        objects = self.source / LIFECYCLE.COLD_ROOT / "objects"
        names = lambda stub: {Path(segment["object"]).name for segment in json.loads(
            Path(str(stub) + LIFECYCLE.STUB_SUFFIX).read_text())["segments"]}
        rootfs_object = hashlib.sha256(rootfs).hexdigest() + ".gz"
        self.assertIn(rootfs_object, names(old_kernel) & names(lane / "dist/compat/rootfs.cpio"))
        expired = (names(old_kernel) | names(main_file)) - names(new_kernel) - {rootfs_object}
        self.assertTrue(expired)
        LIFECYCLE._COLD_STUB_SCANS.clear()
        plan = self.expire_plan(workspace_root=self.lanes)
        cold = {Path(item["path"]).name: item for item in plan["actions"] if item.get("cold_object")}
        self.assertEqual(set(cold), expired)
        reasons = {Path(keep["path"]).name: keep["reason"] for keep in plan["keeps"]
                   if objects in Path(keep["path"]).parents}
        # The lane reopens from its rootfs; a recent original keeps what it shares.
        self.assertEqual(reasons[rootfs_object], "backs_a_build_input_or_shared_layout")
        for name in names(new_kernel) - {rootfs_object}:
            self.assertEqual(reasons[name], "original_within_retention")
        for name in names(shared_input):
            self.assertEqual(reasons[name], "backs_a_build_input_or_shared_layout")
        # A lane the caller excluded keeps everything its stubs restore from.
        LIFECYCLE._COLD_STUB_SCANS.clear()
        spared = self.expire_plan(workspace_root=self.lanes, excluded=[lane])
        self.assertEqual({Path(item["path"]).name for item in spared["actions"]
                          if item.get("cold_object")}, names(main_file))
        # A stub that appeared after the plan makes its object someone's again.
        late = lane / "out/review/later/kernel.elf.cold.json"
        late.parent.mkdir(parents=True)
        shutil.copy(str(main_file) + LIFECYCLE.STUB_SUFFIX, late)
        LIFECYCLE._COLD_STUB_SCANS.clear()
        result = self.apply(plan, ["evidence_bulk_expire"], name="expire-cold")
        self.assertEqual((result["applied"], result["kept"]),
                         (len(expired - names(main_file)), len(names(main_file))))
        for name in expired - names(main_file):
            self.assertFalse((objects / name[:2] / name).exists(), name)
        for name in names(main_file) | names(new_kernel) | {rootfs_object}:
            self.assertTrue((objects / name[:2] / name).is_file(), name)
        record = [entry for entry in map(json.loads, (
            self.source / LIFECYCLE.COLD_ROOT / LIFECYCLE.EXPIRED_OBJECTS).read_text().splitlines())
            if entry["phase"] == "removed"]
        self.assertEqual({Path(entry["object"]).name for entry in record}, expired - names(main_file))
        self.assertTrue(all(str(old_kernel) + LIFECYCLE.STUB_SUFFIX in entry["stubs"] for entry in record))
        # What still has its objects restores exactly; expired evidence says so.
        restored = LIFECYCLE.restore(lane, lane / ("dist/compat/rootfs.cpio" + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(Path(restored["restored"]).read_bytes(), rootfs)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "cold_object_expired_or_missing"):
            LIFECYCLE.restore(lane, Path(str(old_kernel) + LIFECYCLE.STUB_SUFFIX))
        self.assertTrue(Path(str(old_kernel) + LIFECYCLE.STUB_SUFFIX).is_file())

    def journal(self, name):
        return [json.loads(line) for line in (
            self.source / "out/run/storage-lifecycle" / name / "journal.jsonl").read_text().splitlines()]

    def kept_reasons(self, name):
        return [entry["reason"] for entry in self.journal(name) if entry["phase"] == "kept"]

    def cold_pair(self):
        """Two old sessions of the source, compacted, and an expiry plan for
        their objects: (files, contents, object names, object directory, plan)."""
        # Sessions the repository names are compacted, not retired.
        files = [self.session(name, 10, payload=os.urandom(8192))
                 for name in ("referenced-session", "commit-session")]
        contents = [path.read_bytes() for path in files]
        done = self.apply(self.plan(), ["review_bulk_compress"], name="compress-pair")
        self.assertEqual((done["applied"], done["kept"]), (2, 0))
        names = [hashlib.sha256(content).hexdigest() + ".gz" for content in contents]
        LIFECYCLE._COLD_STUB_SCANS.clear()
        plan = self.expire_plan(workspace_root=self.lanes)
        cold = {Path(item["path"]).name: item for item in plan["actions"] if item.get("cold_object")}
        self.assertEqual(set(cold), set(names))
        # The apply takes the largest first: the first object goes first.
        cold[names[0]]["bytes"], cold[names[1]]["bytes"] = 2, 1
        return files, contents, names, self.source / LIFECYCLE.COLD_ROOT / "objects", plan

    def lane_twin(self, lane, content):
        """A closed lane's old file with the bytes of one of the source's."""
        twin = lane / "out/review/s/products/kernel.elf"
        twin.parent.mkdir(parents=True)
        twin.write_bytes(content)
        age(lane / "out/review/s", 10)
        return twin, self.plan(workspace_root=self.lanes)

    def cold_keep(self, plan, name):
        return [keep["reason"] for keep in plan["keeps"] if Path(keep["path"]).name == name]

    def cold_actions(self, plan):
        return {Path(item["path"]).name for item in plan["actions"] if item.get("cold_object")}

    def test_a_cold_object_a_current_document_names_is_not_expired(self):
        # Review of #179, fourth round (P1): a raw evidence file that a current
        # document names is kept (`exact_live_reference_raw`), but once the file
        # was compacted, its cold object was removed although the same document
        # still named it, and the stub could no longer be restored.
        files, contents, names, objects, plan = self.cold_pair()
        relative = os.path.relpath(files[0], self.source)
        # The plan above was made before any document named the file.  Now one does.
        (self.source / "docs/later.md").write_text("evidence: " + relative + ".\n")
        # Named before a plan: the plan keeps the object and says why.
        LIFECYCLE._COLD_STUB_SCANS.clear()
        seen = self.expire_plan(workspace_root=self.lanes)
        self.assertEqual(self.cold_actions(seen), {names[1]})
        self.assertEqual(self.cold_keep(seen, names[0]), ["exact_live_reference_cold"])
        # Named after a plan: the apply looks again right before the removal.
        # Nothing about the stub, the cold registry or the unit changed.
        result = self.apply(plan, ["evidence_bulk_expire"], name="named-after-plan", max_actions=1)
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertEqual(self.kept_reasons("named-after-plan"), ["exact_live_reference_cold"])
        self.assertTrue((objects / names[0][:2] / names[0]).is_file())
        # A document that names the stub keeps the object it restores from.
        stub = os.path.relpath(str(files[1]) + LIFECYCLE.STUB_SUFFIX, self.source)
        (self.source / "docs/later.md").write_text("restore from `" + stub + "`\n")
        LIFECYCLE._COLD_STUB_SCANS.clear()
        seen = self.expire_plan(workspace_root=self.lanes)
        self.assertEqual(self.cold_actions(seen), {names[0]})
        self.assertEqual(self.cold_keep(seen, names[1]), ["exact_live_reference_cold"])
        # A document written between two objects of one apply is seen for the second.
        first = self.apply(plan, ["evidence_bulk_expire"], name="one", max_actions=1)
        self.assertEqual((first["applied"], first["kept"]), (1, 0))
        self.assertFalse((objects / names[0][:2] / names[0]).exists())
        (self.source / "docs/later.md").write_text("restore from `" + stub + "` (edited)\n")
        second = self.apply(plan, ["evidence_bulk_expire"], name="two")
        self.assertEqual(second["applied"], 0)
        self.assertIn("exact_live_reference_cold", self.kept_reasons("two"))
        restored = LIFECYCLE.restore(self.source, Path(str(files[1]) + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(Path(restored["restored"]).read_bytes(), contents[1])
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "cold_object_expired_or_missing"):
            LIFECYCLE.restore(self.source, Path(str(files[0]) + LIFECYCLE.STUB_SUFFIX))

    def test_documents_written_while_they_are_read_keep_the_object_for_that_pass(self):
        # Review of #179, fifth round (P1): a document changed while the
        # documents were read.  The change was detected, the cache was marked to
        # be read again next time, and the names read before the change were
        # still returned for this decision: the object a document now named was
        # removed and could not be restored.
        files, contents, names, objects, plan = self.cold_pair()
        relative = os.path.relpath(files[0], self.source)
        original = LIFECYCLE.live_repository_references
        written = []

        def write_while_reading(checkout):
            read = original(checkout)
            if not written and Path(checkout) == self.source:
                # The reference lands after the documents were listed and read.
                (self.source / "docs/during.md").write_text("evidence: " + relative + ".\n")
                written.append(checkout)
            return read

        LIFECYCLE._LIVE_REFERENCES.read.clear()
        LIFECYCLE.live_repository_references = write_while_reading
        try:
            first = self.apply(plan, ["evidence_bulk_expire"], name="changed-while-read", max_actions=1)
        finally:
            LIFECYCLE.live_repository_references = original
        self.assertEqual(len(written), 1, "the write happened inside the read")
        self.assertEqual((first["applied"], first["kept"]), (0, 1))
        self.assertEqual(self.kept_reasons("changed-while-read"),
                         ["live_reference_changed_during_read_keep"])
        self.assertTrue((objects / names[0][:2] / names[0]).is_file())
        # Nothing read across the change is used again: the next pass reads
        # the documents anew, sees the reference and keeps the object for it.
        self.assertNotIn(self.source, LIFECYCLE._LIVE_REFERENCES.read)
        LIFECYCLE._COLD_STUB_SCANS.clear()
        again = self.expire_plan(workspace_root=self.lanes)
        self.assertEqual(self.cold_keep(again, names[0]), ["exact_live_reference_cold"])
        second = self.apply(plan, ["evidence_bulk_expire"], name="after-the-change", max_actions=1)
        self.assertEqual((second["applied"], second["kept"]), (0, 1))
        self.assertEqual(self.kept_reasons("after-the-change"), ["exact_live_reference_cold"])
        self.assertTrue((objects / names[0][:2] / names[0]).is_file())
        # The file the document names can still be restored, byte for byte.
        restored = LIFECYCLE.restore(self.source, Path(str(files[0]) + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(Path(restored["restored"]).read_bytes(), contents[0])

    def test_documents_that_cannot_be_read_keep_the_objects_they_might_name(self):
        files, contents, names, objects, plan = self.cold_pair()
        lane = self.lane("closed")
        twin, compress = self.lane_twin(lane, contents[0])
        done = self.apply(compress, ["workspace_bulk_compress"], name="compress-twin")
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        # A directory of the lane's documents cannot be listed: what it holds
        # may name the lane's file.  The object the lane shares stays; the
        # source's other object, which no unreadable document can name, goes.
        hidden = lane / "docs/private"
        hidden.mkdir(parents=True)
        (hidden / "note.md").write_text("see " + os.path.relpath(twin, lane) + "\n")
        os.chmod(hidden, 0)
        try:
            LIFECYCLE._COLD_STUB_SCANS.clear()
            seen = self.expire_plan(workspace_root=self.lanes)
            self.assertEqual(self.cold_actions(seen), {names[1]})
            reason = self.cold_keep(seen, names[0])
            self.assertEqual(len(reason), 1)
            self.assertTrue(reason[0].startswith(
                "live_reference_unreadable_keep:live_reference_source_unreadable:"), reason)
        finally:
            os.chmod(hidden, 0o700)
        # With every document readable and none naming them, both are free.
        shutil.rmtree(hidden)
        LIFECYCLE._COLD_STUB_SCANS.clear()
        free = self.expire_plan(workspace_root=self.lanes)
        self.assertEqual(self.cold_actions(free), set(names))
        # The source's documents become unreadable after that plan: the apply
        # removes nothing, because any object might be named there.
        blocked = self.source / "docs/private"
        blocked.mkdir()
        os.chmod(blocked, 0)
        try:
            LIFECYCLE._COLD_STUB_SCANS.clear()
            result = self.apply(free, ["evidence_bulk_expire"], name="unreadable-documents")
        finally:
            os.chmod(blocked, 0o700)
        self.assertEqual((result["applied"], result["kept"]), (0, 2))
        for reason in self.kept_reasons("unreadable-documents"):
            self.assertTrue(reason.startswith("live_reference_unreadable_keep:"), reason)
        for name in names:
            self.assertTrue((objects / name[:2] / name).is_file())

    def test_a_place_that_is_no_repository_is_asked_for_its_documents_only(self):
        # A lane location may hold a directory without a repository: it has no
        # HEAD to ask, and that alone does not keep (or free) anything.
        files, contents, names, objects, plan = self.cold_pair()
        nameless = self.root / "parallel-source" / "no-manifest"
        copied = nameless / "out/review/s/kernel.elf.cold.json"
        copied.parent.mkdir(parents=True)
        shutil.copy(str(files[1]) + LIFECYCLE.STUB_SUFFIX, copied)
        age(nameless / "out/review/s", 10)
        self.assertFalse(LIFECYCLE.checkout_is_repository(nameless))
        LIFECYCLE._COLD_STUB_SCANS.clear()
        self.assertEqual(self.cold_actions(self.expire_plan()), set(names))
        (nameless / "docs").mkdir()
        (nameless / "docs/note.md").write_text("kept: out/review/s/kernel.elf\n")
        LIFECYCLE._COLD_STUB_SCANS.clear()
        seen = self.expire_plan()
        self.assertEqual(self.cold_actions(seen), {names[0]})
        self.assertEqual(self.cold_keep(seen, names[1]), ["exact_live_reference_cold"])

    def test_an_object_a_compaction_named_after_the_expiry_scan_is_kept(self):
        # Review of #179, second round (P1): the stubs were read once and
        # trusted for a minute, and nothing kept a compaction in another lane
        # from naming an object in between.
        files, contents, names, objects, plan = self.cold_pair()
        lane = self.lane("closed")
        first = self.apply(plan, ["evidence_bulk_expire"], name="expire-first", max_actions=1)
        self.assertEqual((first["applied"], first["kept"]), (1, 0))
        self.assertFalse((objects / names[0][:2] / names[0]).exists())
        # The scan of that apply is seconds old.  A lane's file with the bytes
        # of the second object is compacted now: no new object, a new stub.
        twin, compress = self.lane_twin(lane, contents[1])
        done = self.apply(compress, ["workspace_bulk_compress"], name="compress-twin")
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        self.assertFalse(twin.exists())
        log = [json.loads(line) for line in (
            self.source / LIFECYCLE.COLD_ROOT / LIFECYCLE.COLD_REFERENCES).read_text().splitlines()]
        self.assertEqual((log[-1]["stub"], log[-1]["objects"]),
                         (str(twin) + LIFECYCLE.STUB_SUFFIX, [names[1]]))
        second = self.apply(plan, ["evidence_bulk_expire"], name="expire-second")
        self.assertEqual((second["applied"], second["partial_effect_possible"]), (0, False))
        self.assertIn("cold_object_stubs_changed_replan", self.kept_reasons("expire-second"))
        self.assertTrue((objects / names[1][:2] / names[1]).is_file())
        restored = LIFECYCLE.restore(lane, Path(str(twin) + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(Path(restored["restored"]).read_bytes(), contents[1])

    def test_compaction_and_removal_exclude_each_other_and_give_up_on_a_busy_store(self):
        files, contents, names, objects, plan = self.cold_pair()
        fresh = self.session("referenced-session", 10, payload=os.urandom(8192), leaf="logs/boot.bin")
        compress = self.plan()
        lock = self.source / LIFECYCLE.COLD_ROOT / LIFECYCLE.COLD_STORE_LOCK
        holder = os.open(lock, os.O_RDWR)
        try:
            with mock.patch.object(LIFECYCLE, "COLD_LOCK_WAIT_SECONDS", 0.05):
                fcntl.flock(holder, fcntl.LOCK_SH)  # Someone is compacting.
                busy = self.apply(plan, ["evidence_bulk_expire"], name="expire-busy")
                self.assertEqual((busy["applied"], busy["kept"]), (0, 2))
                self.assertEqual(set(self.kept_reasons("expire-busy")), {"cold_store_busy_keep"})
                fcntl.flock(holder, fcntl.LOCK_EX)  # Someone is removing.
                waited = self.apply(compress, ["review_bulk_compress"], name="compress-busy")
                self.assertEqual((waited["applied"], waited["kept"]), (0, 1))
                self.assertEqual(self.kept_reasons("compress-busy"), ["cold_store_busy_keep"])
                # A restore reads the objects under the same lock.
                stub = Path(str(files[0]) + LIFECYCLE.STUB_SUFFIX)
                with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "cold_store_busy_keep"):
                    LIFECYCLE.restore(self.source, stub)
                self.assertEqual((stub.is_file(), files[0].exists(), os.listdir(files[0].parent)),
                                 (True, False, [stub.name]))
        finally:
            os.close(holder)
        self.assertTrue(fresh.is_file())
        self.assertFalse(Path(str(fresh) + LIFECYCLE.STUB_SUFFIX).exists())
        for name in names:
            self.assertTrue((objects / name[:2] / name).is_file())
        done = self.apply(compress, ["review_bulk_compress"], name="compress-free")
        self.assertEqual((done["applied"], done["kept"]), (1, 0))

    def test_objects_go_only_through_the_store_owners_own_helper_and_not_during_its_maintenance(self):
        files, contents, names, objects, plan = self.cold_pair()
        helper = self.source / "scripts/kagiroi_storage_lifecycle.py"
        helper.parent.mkdir()
        helper.write_text("# a helper from before the store lock: its compaction takes none\n")
        other = self.apply(plan, ["evidence_bulk_expire"], name="other-helper")
        self.assertEqual((other["applied"], other["kept"]), (0, 2))
        self.assertEqual(set(self.kept_reasons("other-helper")), {"cold_store_owner_helper_differs_keep"})
        shutil.copy(SCRIPT, helper)
        directory = self.source / LIFECYCLE.AUTO_DIR
        directory.mkdir(parents=True, exist_ok=True)
        maintenance = os.open(directory / "maintain.lock", os.O_WRONLY | os.O_CREAT, 0o600)
        try:
            fcntl.flock(maintenance, fcntl.LOCK_EX)
            during = self.apply(plan, ["evidence_bulk_expire"], name="during-maintenance")
        finally:
            os.close(maintenance)
        self.assertEqual((during["applied"], during["kept"]), (0, 2))
        self.assertEqual(set(self.kept_reasons("during-maintenance")), {"maintenance_in_progress_keep"})
        done = self.apply(plan, ["evidence_bulk_expire"], name="own-helper")
        self.assertEqual((done["applied"], done["kept"]), (2, 0))

    def test_a_reference_that_cannot_be_read_keeps_every_object(self):
        # Review of #179, second round (P2): an unreadable stub was left out of
        # the map, so the one reference protecting an object disappeared.
        files, contents, names, objects, plan = self.cold_pair()
        stub = Path(str(files[1]) + LIFECYCLE.STUB_SUFFIX)
        gone = {"path": "/x/out/review/s/a.cold.json", "evidence": True, "mtime": 0,
                "checkout": str(self.source), "unit": str(self.source / "out/review/gone")}
        self.assertEqual(LIFECYCLE.cold_stubs_keep_reason([gone], 10, [], {}),
                         "unit_unreadable_keep:FileNotFoundError")

        def blind(reason):
            LIFECYCLE._COLD_STUB_SCANS.clear()
            again = self.expire_plan(workspace_root=self.lanes)
            self.assertEqual([item for item in again["actions"] if item.get("cold_object")], [])
            self.assertEqual([keep["reason"] for keep in again["keeps"]
                              if keep["path"] == str(objects)], [reason])

        os.chmod(stub, 0)
        try:
            blind("cold_reference_scan_incomplete:" + str(stub))
            kept = self.apply(plan, ["evidence_bulk_expire"], name="unread-stub")
        finally:
            os.chmod(stub, 0o600)
        self.assertEqual((kept["applied"], kept["kept"]), (0, 2))
        self.assertEqual(set(self.kept_reasons("unread-stub")),
                         {"cold_reference_scan_incomplete:" + str(stub)})
        # A stub that is damaged may have named anything.
        whole, times = stub.read_bytes(), os.lstat(stub)
        stub.write_bytes(whole[:len(whole) // 2])
        blind("cold_reference_scan_incomplete:" + str(stub))
        stub.write_bytes(whole)
        os.utime(stub, ns=(times.st_atime_ns, times.st_mtime_ns))
        # A directory of the unit that cannot be listed may hold today's write
        # (the freshness of a stub's unit used to be read with errors ignored).
        recent = stub.parents[1] / "recent"
        recent.mkdir()
        (recent / "progress.txt").write_text("written today")
        os.chmod(recent, 0)
        try:
            blind("cold_reference_scan_incomplete:" + str(recent))
        finally:
            os.chmod(recent, 0o700)
        # Readable: the write is seen and keeps the object of that unit only.
        LIFECYCLE._COLD_STUB_SCANS.clear()
        seen = self.expire_plan(workspace_root=self.lanes)
        self.assertEqual({Path(item["path"]).name for item in seen["actions"]
                          if item.get("cold_object")}, {names[0]})
        self.assertEqual([keep["reason"] for keep in seen["keeps"]
                          if Path(keep["path"]).name == names[1]], ["written_within_retention"])
        # A lane location that cannot be listed may hold a stub as well.
        self.lanes.mkdir(exist_ok=True)
        os.chmod(self.lanes, 0)
        try:
            blind("cold_reference_scan_incomplete:lane_locations:PermissionError")
        finally:
            os.chmod(self.lanes, 0o700)
        for name in names:
            self.assertTrue((objects / name[:2] / name).is_file())

    def lane_in(self, root, name):
        record = WORKSPACE.create_workspace(self.source, root, name, owner="session-a",
                                            ttl_hours=1, copy_rootfs=False)
        WORKSPACE.update_lease(root, name, "session-a", "release")
        return Path(record["workspace"])

    def share_as_rootfs(self, root, name, content):
        """A closed lane under `root` whose build input has the bytes of one
        of the source's compacted files; compacted by the regular plan."""
        lane = self.lane_in(root, name)
        rootfs = lane / "dist/compat/rootfs.cpio"
        rootfs.parent.mkdir(parents=True)
        rootfs.write_bytes(content)
        age(lane / "dist", 10)
        done = self.apply(self.plan(workspace_root=root), ["workspace_bulk_compress"],
                          name="compress-" + name)
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        self.assertFalse(rootfs.exists())
        return lane, Path(str(rootfs) + LIFECYCLE.STUB_SUFFIX)

    def cold_plan(self, **options):
        LIFECYCLE._COLD_STUB_SCANS.clear()
        plan = self.expire_plan(**options)
        objects = self.source / LIFECYCLE.COLD_ROOT / "objects"
        return ({Path(item["path"]).name for item in plan["actions"] if item.get("cold_object")},
                {Path(keep["path"]).name: keep["reason"] for keep in plan["keeps"]
                 if objects in Path(keep["path"]).parents or Path(keep["path"]) == objects}, plan)

    def test_a_stub_recorded_under_another_workspace_root_keeps_its_object(self):
        # Review of #179, third round (P1): the places read were the root
        # given to this command, the configured one and the default ones.  A
        # lane made under another explicit root was recorded in the store's
        # log and then never looked at: a plan without that root removed the
        # object its build input restores from.
        files, contents, names, objects, _ = self.cold_pair()
        LIFECYCLE._COLD_STUB_SCANS.clear()
        before = self.expire_plan()  # No root; both objects are the source's alone.
        self.assertEqual(len([item for item in before["actions"] if item.get("cold_object")]), 2)
        second_root = self.root / "second-root"
        first, first_stub = self.share_as_rootfs(self.lanes, "one", contents[0])
        second, _ = self.share_as_rootfs(second_root, "two", contents[1])
        # Whatever root a later command names, or none: both lanes are read.
        for options in ({}, {"workspace_root": second_root}, {"workspace_root": self.lanes}):
            planned, reasons, _ = self.cold_plan(**options)
            self.assertEqual(planned, set(), options)
            self.assertEqual({reasons[name] for name in names},
                             {"backs_a_build_input_or_shared_layout"}, options)
        # A plan from before the lanes were made is applied without a root.
        LIFECYCLE._COLD_STUB_SCANS.clear()
        late = self.apply(before, ["evidence_bulk_expire"], name="expire-rootless")
        self.assertEqual((late["applied"], late["kept"], late["partial_effect_possible"]), (0, 2, False))
        self.assertEqual(set(self.kept_reasons("expire-rootless")), {"cold_object_stubs_changed_replan"})
        # The recorded root cannot be read: nothing is known to be free.
        os.chmod(self.lanes, 0)
        try:
            planned, reasons, _ = self.cold_plan(workspace_root=second_root)
        finally:
            os.chmod(self.lanes, 0o700)
        self.assertEqual((planned, reasons[objects.name]),
                         (set(), "cold_reference_scan_incomplete:" + str(first)))
        # The recorded lane is not there (its volume is away, or it was moved
        # by hand): what it was recorded to name stays.
        away = self.root / "away"
        os.rename(self.lanes, away)
        planned, reasons, plan = self.cold_plan()
        self.assertEqual(planned, set())
        self.assertEqual(reasons[names[0]], "recorded_checkout_missing_keep:" + str(first))
        self.assertEqual(reasons[names[1]], "backs_a_build_input_or_shared_layout")
        os.rename(away, self.lanes)
        restored = LIFECYCLE.restore(first, first_stub)
        self.assertEqual(Path(restored["restored"]).read_bytes(), contents[0])
        # Only a removal made through the helper says that a lane's stubs are gone.
        shutil.rmtree(first)
        self.assertEqual(self.cold_plan()[1][names[0]], "recorded_checkout_missing_keep:" + str(first))
        self.assertTrue(LIFECYCLE.note_cold_release(self.source, first))
        planned, reasons, plan = self.cold_plan()
        self.assertEqual(planned, {names[0]})
        done = self.apply(plan, ["evidence_bulk_expire"], name="expire-released")
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        self.assertTrue((objects / names[1][:2] / names[1]).is_file())

    def test_an_object_from_before_the_registry_is_never_shown_to_be_free(self):
        # Stubs made before the store kept a registry may sit under a root no
        # record points to.
        files, contents, names, objects, plan = self.cold_pair()
        registry = self.source / LIFECYCLE.COLD_ROOT / LIFECYCLE.COLD_REFERENCES
        lines = registry.read_text().splitlines(keepends=True)
        events = [json.loads(line) for line in lines]
        self.assertEqual(sorted(event["object"] for event in events if event["event"] == "create"),
                         sorted(names))
        self.assertEqual({event["checkout"] for event in events if event["event"] == "add"},
                         {str(self.source)})
        # The first object's creation is not on record.
        registry.write_text("".join(line for line, event in zip(lines, events)
                                    if event.get("object") != names[0]))
        planned, reasons, _ = self.cold_plan()
        self.assertEqual((planned, reasons[names[0]]),
                         ({names[1]}, "cold_object_predates_reference_registry"))
        # No registry at all: a store from before it.
        registry.unlink()
        planned, reasons, _ = self.cold_plan()
        self.assertEqual((planned, {reasons[name] for name in names}),
                         (set(), {"cold_object_predates_reference_registry"}))
        LIFECYCLE._COLD_STUB_SCANS.clear()
        kept = self.apply(plan, ["evidence_bulk_expire"], name="expire-legacy")
        self.assertEqual((kept["applied"], kept["kept"]), (0, 2))
        self.assertEqual(set(self.kept_reasons("expire-legacy")),
                         {"cold_object_predates_reference_registry"})

    def test_a_registry_that_cannot_be_read_whole_keeps_every_object(self):
        files, contents, names, objects, plan = self.cold_pair()
        registry = self.source / LIFECYCLE.COLD_ROOT / LIFECYCLE.COLD_REFERENCES
        whole = registry.read_bytes()
        count = len(whole.splitlines())
        for damage, reason in ((whole + b'{"event":"add","checko', "registry:torn"),
                               (whole + b"not an event\n", "registry:line_%d" % (count + 1)),
                               (whole + b'{"event":"forget","checkout":"/x"}\n',
                                "registry:line_%d" % (count + 1)),
                               (whole + b'{"event":"add","checkout":"relative","stub":"s",'
                                b'"objects":[]}\n', "registry:line_%d" % (count + 1))):
            registry.write_bytes(damage)
            planned, reasons, _ = self.cold_plan()
            self.assertEqual((planned, reasons[objects.name]),
                             (set(), "cold_reference_scan_incomplete:" + reason))
        # A torn end is closed by the next writer and stays unreadable: the
        # store goes on taking files, and gives none up until someone looks.
        registry.write_bytes(whole + b'{"event":"add","checko')
        fresh = self.session("referenced-session", 10, payload=os.urandom(8192), leaf="logs/boot.bin")
        done = self.apply(self.plan(), ["review_bulk_compress"], name="compress-after-torn")
        self.assertEqual((done["applied"], done["kept"]), (1, 0))
        self.assertTrue(registry.read_bytes().startswith(whole + b'{"event":"add","checko\n{'))
        planned, reasons, _ = self.cold_plan()
        self.assertEqual((planned, reasons[objects.name]),
                         (set(), "cold_reference_scan_incomplete:registry:line_%d" % (count + 1)))

    def short_write(self, wanted, then=None):
        """`os.write` that writes half of the first record `wanted` picks and
        says so; `then` is what the write after it does (an error to raise),
        or "nothing" for a first write that writes nothing at all."""
        real, state = os.write, {"step": 0}

        def write(descriptor, data):
            raw = bytes(data)
            if state["step"] == 0 and wanted(raw):
                state["step"] = 1
                if then == "nothing":
                    return 0
                return real(descriptor, raw[:len(raw) // 2])
            if state["step"] == 1:
                state["step"] = 2
                if isinstance(then, OSError):
                    raise then
            return real(descriptor, data)

        return mock.patch.object(LIFECYCLE.os, "write", write), state

    def test_a_record_is_written_whole_before_the_step_it_allows(self):
        # Review of #179, third round (P2): `os.write` wrote half of the
        # intent line and said so; the length was ignored, the file was
        # removed, and the result said one clean removal with no valid line.
        full = OSError(errno.ENOSPC, "No space left on device")
        intent = lambda raw: b"private_name" in raw and b'"intent"' in raw
        removed = lambda raw: b"private_name" in raw and b'"removed"' in raw
        (target,) = self.old_unit(files=("a.bin",))
        content, unit = target.read_bytes(), target.parents[1]
        manifest = unit / LIFECYCLE.EXPIRED_MANIFEST
        plan = self.expire_plan()
        # The rest of the line cannot be written, or nothing can: nothing is touched.
        for name, then in (("intent-short-then-full", full), ("intent-no-progress", "nothing")):
            patch, state = self.short_write(intent, then)
            with patch:
                result = self.apply(plan, ["evidence_bulk_expire"], name=name)
            self.assertGreaterEqual(state["step"], 1, name)
            self.assertEqual((result["applied"], result["kept"], result["partial_effect_possible"]),
                             (0, 1, False), name)
            self.assertEqual((target.read_bytes(), os.listdir(target.parent)), (content, ["a.bin"]))
            self.assertEqual(manifest.read_bytes(), b"", "no part of a line is left behind")
        # The rest is written on the next try: the line is whole and the file goes.
        patch, state = self.short_write(intent)
        with patch:
            result = self.apply(plan, ["evidence_bulk_expire"], name="intent-short-then-whole")
        self.assertEqual((state["step"], result["applied"], target.exists()), (2, 1, False))
        self.assertEqual([json.loads(line)["phase"] for line in manifest.read_text().splitlines()],
                         ["intent", "removed"])
        # The closing line cannot be completed: the removal is reported as partial.
        (other,) = self.old_unit(name="other-session", files=("a.bin",))
        manifest = other.parents[1] / LIFECYCLE.EXPIRED_MANIFEST
        plan = self.expire_plan(excluded=[unit])
        patch, state = self.short_write(removed, full)
        with patch:
            result = self.apply(plan, ["evidence_bulk_expire"], name="removed-short-then-full")
        self.assertFalse(other.exists())
        self.assertEqual((result["applied"], result["partial_effect_possible"]), (0, True))
        last = self.journal("removed-short-then-full")[-1]
        self.assertEqual((last["phase"], last["removed_entries"]), ("partial", 1))
        self.assertEqual([json.loads(line)["phase"] for line in manifest.read_text().splitlines()],
                         ["intent"], "the half-written closing line was taken back out")

    def test_record_lines_of_several_writers_are_never_mixed_or_torn(self):
        directory = self.root / "records"
        directory.mkdir()
        descriptor = LIFECYCLE.open_directory(str(directory))
        self.addCleanup(os.close, descriptor)
        payload = "x" * 200_000  # Larger than what one write is promised to keep together.

        def writer(index):
            for turn in range(8):
                LIFECYCLE.append_record(descriptor, "log", LIFECYCLE.canonical(
                    {"writer": index, "turn": turn, "payload": payload}))

        threads = [threading.Thread(target=writer, args=(index,)) for index in range(6)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        lines = (directory / "log").read_bytes().splitlines()
        self.assertEqual(sorted((json.loads(line)["writer"], json.loads(line)["turn"]) for line in lines),
                         [(index, turn) for index in range(6) for turn in range(8)])
        # The turn is a lock of the record file itself: a writer waits for it.
        (directory / "held").touch()
        holder = os.open(directory / "held", os.O_RDWR)
        fcntl.flock(holder, fcntl.LOCK_EX)
        waiting = threading.Thread(target=LIFECYCLE.append_record, args=(descriptor, "held", b"{}"))
        waiting.start()
        waiting.join(0.3)
        self.assertEqual((waiting.is_alive(), (directory / "held").read_bytes()), (True, b""))
        os.close(holder)
        waiting.join(10)
        self.assertEqual((directory / "held").read_bytes(), b"{}\n")
        # A line that could be neither completed nor taken back is closed off
        # by the next writer instead of being run into.
        with mock.patch.object(LIFECYCLE.os, "ftruncate", side_effect=OSError(errno.EIO, "I/O")):
            patch, _ = self.short_write(lambda raw: b"torn" in raw, OSError(errno.ENOSPC, "full"))
            with patch, self.assertRaises(OSError):
                LIFECYCLE.append_record(descriptor, "log", LIFECYCLE.canonical({"torn": payload}))
        LIFECYCLE.append_record(descriptor, "log", LIFECYCLE.canonical({"after": True}))
        tail = (directory / "log").read_bytes().splitlines()
        self.assertEqual((len(tail), json.loads(tail[-1])), (len(lines) + 2, {"after": True}))
        with self.assertRaises(ValueError):
            json.loads(tail[-2])

    def test_a_failure_after_the_move_puts_the_file_back_or_says_where_it_is(self):
        # Review of #179, second round (P2): the file was moved to a private
        # name, the record could not be written, and the result said nothing
        # had happened while the planned path was gone.
        (target,) = self.old_unit(files=("a.bin",))
        content, unit = target.read_bytes(), target.parents[1]
        plan = self.expire_plan()

        def no_space(directory_fd, name, line):
            raise OSError(errno.ENOSPC, "No space left on device")

        def no_removal(directory_fd, name):
            raise OSError(errno.EIO, "Input/output error")

        def intact(result, name):
            self.assertEqual((result["applied"], result["kept"], result["partial_effect_possible"]),
                             (0, 1, False), name)
            self.assertEqual(target.read_bytes(), content)
            self.assertEqual(os.listdir(target.parent), ["a.bin"])

        # The record cannot be written: the name is never touched.
        with mock.patch.object(LIFECYCLE, "append_record", no_space):
            intact(self.apply(plan, ["evidence_bulk_expire"], name="no-space"), "no-space")
        self.assertFalse((unit / LIFECYCLE.EXPIRED_MANIFEST).exists())
        # The removal fails after the move: the file is back under its name.
        with mock.patch.object(LIFECYCLE, "remove_quarantined", no_removal):
            intact(self.apply(plan, ["evidence_bulk_expire"], name="put-back"), "put-back")
        lines = [json.loads(line) for line in (unit / LIFECYCLE.EXPIRED_MANIFEST).read_text().splitlines()]
        self.assertEqual([(entry["phase"], entry["relative_path"]) for entry in lines],
                         [("intent", "products/a.bin")])
        # The line written for nothing does not make the unit look used.
        again = self.expire_plan()
        self.assertEqual([item["relative_path"] for item in again["actions"]], ["out/review/old-session"])

        # The name is taken again before the file can go back: it is reported.
        def retake(stage, directory_fd, name):
            if stage == "moved":
                descriptor = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600,
                                     dir_fd=directory_fd)
                os.write(descriptor, b"someone else's new file")
                os.close(descriptor)

        with mock.patch.object(LIFECYCLE, "remove_quarantined", no_removal), \
                mock.patch.object(LIFECYCLE, "EXPIRE_TEST_HOOK", retake):
            displaced = self.apply(again, ["evidence_bulk_expire"], name="displaced")
        self.assertEqual((displaced["applied"], displaced["kept"], displaced["partial_effect_possible"]),
                         (0, 1, True))
        last = self.journal("displaced")[-1]
        self.assertEqual((last["phase"], last["removed_entries"]), ("partial", 0))
        prefix = "expire_displaced_entry_left_as:"
        self.assertTrue(last["reason"].startswith(prefix + ".expire-"), last["reason"])
        private = last["reason"][len(prefix):]
        self.assertEqual((target.parent / private).read_bytes(), content, "nothing was lost")
        self.assertEqual(target.read_bytes(), b"someone else's new file")
        lines = [json.loads(line) for line in (unit / LIFECYCLE.EXPIRED_MANIFEST).read_text().splitlines()]
        self.assertEqual((lines[-1]["phase"], lines[-1]["private_name"], lines[-1]["relative_path"]),
                         ("intent", private, "products/a.bin"))

        # The file is gone and only the closing line fails: one removal is reported.
        (other,) = self.old_unit(name="other-session", files=("a.bin",))
        plan = self.expire_plan(excluded=[unit])
        real = LIFECYCLE.append_record

        def closing_line_fails(directory_fd, name, line):
            if json.loads(line)["phase"] == "removed":
                raise OSError(errno.EIO, "Input/output error")
            real(directory_fd, name, line)

        with mock.patch.object(LIFECYCLE, "append_record", closing_line_fails):
            unrecorded = self.apply(plan, ["evidence_bulk_expire"], name="unrecorded")
        self.assertFalse(other.exists())
        self.assertEqual((unrecorded["applied"], unrecorded["partial_effect_possible"]), (0, True))
        last = self.journal("unrecorded")[-1]
        self.assertEqual((last["phase"], last["removed_entries"]), ("partial", 1))
        self.assertTrue(last["reason"].startswith("expire_removed_but_unrecorded:a.bin"))

    def test_a_cold_object_moved_aside_is_put_back_or_reported(self):
        files, contents, names, objects, plan = self.cold_pair()
        first = objects / names[0][:2] / names[0]
        packed = first.read_bytes()

        def no_space(directory_fd, name, line):
            raise OSError(errno.ENOSPC, "No space left on device")

        def no_removal(directory_fd, name):
            raise OSError(errno.EIO, "Input/output error")

        with mock.patch.object(LIFECYCLE, "append_record", no_space):
            full = self.apply(plan, ["evidence_bulk_expire"], name="cold-no-space", max_actions=1)
        with mock.patch.object(LIFECYCLE, "remove_quarantined", no_removal):
            back = self.apply(plan, ["evidence_bulk_expire"], name="cold-put-back", max_actions=1)
        for result in (full, back):
            self.assertEqual((result["applied"], result["kept"], result["partial_effect_possible"]),
                             (0, 1, False))
        expected_shard = {name for name in names if name[:2] == names[0][:2]}
        self.assertEqual((first.read_bytes(), set(os.listdir(first.parent))), (packed, expected_shard))
        restored = LIFECYCLE.restore(self.source, Path(str(files[0]) + LIFECYCLE.STUB_SUFFIX))
        self.assertEqual(Path(restored["restored"]).read_bytes(), contents[0])

        def retake(stage, directory_fd, name):
            if stage == "moved":
                os.close(os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600,
                                 dir_fd=directory_fd))

        second = objects / names[1][:2] / names[1]
        packed = second.read_bytes()
        plan["actions"] = [item for item in plan["actions"] if item["path"] == str(second)]
        with mock.patch.object(LIFECYCLE, "remove_quarantined", no_removal), \
                mock.patch.object(LIFECYCLE, "EXPIRE_TEST_HOOK", retake):
            displaced = self.apply(plan, ["evidence_bulk_expire"], name="cold-displaced")
        self.assertEqual((displaced["applied"], displaced["kept"], displaced["partial_effect_possible"]),
                         (0, 1, True))
        last = self.journal("cold-displaced")[-1]
        private = last["reason"][len("expire_displaced_entry_left_as:"):]
        self.assertEqual((last["phase"], (second.parent / private).read_bytes()), ("partial", packed))

    def test_a_lane_flight_end_runs_the_origin_checkouts_own_maintenance(self):
        lane = self.root / "parallel-source" / "lane"
        (lane / ".git/kagiroi").mkdir(parents=True)
        manifest = lane / ".git/kagiroi/parallel-workspace.json"
        # Not a lane: nothing is run for anyone else.
        self.assertIsNone(LIFECYCLE.maintain_origin(self.source, "flight-end"))
        manifest.write_text(json.dumps({"workspace": str(lane) + "-copied",
                                        "source_repository": str(self.source)}))
        self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"],
                         "origin_manifest_invalid")
        manifest.write_text(json.dumps({"workspace": str(lane),
                                        "source_repository": str(self.source)}))
        # The origin did not opt in, or has no helper of its own: nothing is run.
        self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"],
                         "origin_auto_disabled")
        self.enable(min_free_bytes=1)
        self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"],
                         "origin_auto_disabled")
        (self.source / "scripts").mkdir()
        # Only the lifecycle helpers and their workspace dependency run in the origin.
        for helper in (*SCRIPT.parent.glob("kagiroi_*_lifecycle.py"),
                       SCRIPT.with_name("kagiroi_parallel_workspace.py")):
            shutil.copy(helper, self.source / "scripts" / helper.name)
        # The origin's own helper answers with the origin's own configuration.
        healthy = LIFECYCLE.maintain_origin(lane, "flight-end")
        self.assertEqual((healthy["origin"], healthy["skip_reason"], healthy["exit_code"]),
                         (str(self.source), "free_space_healthy", 0))
        self.assertFalse((self.source / LIFECYCLE.AUTO_RUNS).exists())
        # Below the origin's threshold it runs there, once per the origin's interval.
        self.enable(min_free_bytes=1 << 62)
        require_process_inventory(self)
        ran = LIFECYCLE.maintain_origin(lane, "flight-end")
        self.assertTrue(ran["performed"], ran)
        self.assertTrue(Path(ran["run"]).is_relative_to(self.source / LIFECYCLE.AUTO_RUNS))
        self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"],
                         "interval_not_elapsed")
        # Every time bound the origin's own validation accepts is accepted here
        # (review of #179: a valid 3601 s configuration was never started).
        config = self.source / LIFECYCLE.AUTO_DIR / "auto.json"
        valid = json.loads(config.read_text())
        for seconds, reason in ((3601, "interval_not_elapsed"),
                                (LIFECYCLE.MAX_AUTO_SECONDS, "interval_not_elapsed"),
                                (LIFECYCLE.MAX_AUTO_SECONDS + 1, "origin_auto_config_invalid")):
            config.write_text(json.dumps(dict(valid, flight_end_max_seconds=seconds)))
            self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"], reason,
                             seconds)
        config.write_text(json.dumps(valid))
        # The command line carries it too, beside the lane's own result.
        completed = subprocess.run(
            [sys.executable, "-I", "-S", str(SCRIPT), "maintain", "--source", str(lane),
             "--trigger", "flight-end"], capture_output=True, text=True, check=False)
        record = json.loads(completed.stdout)
        self.assertEqual((record["skip_reason"], record["origin_maintenance"]["skip_reason"]),
                         ("auto_disabled", "interval_not_elapsed"))
        manifest.write_text(json.dumps({"workspace": str(lane),
                                        "source_repository": str(self.root / "gone")}))
        self.assertEqual(LIFECYCLE.maintain_origin(lane, "flight-end")["skip_reason"],
                         "origin_unavailable")

    def rest(self, lane, hours):
        """Set when the lane last committed, switched branches or ran a flight."""
        stamp = time.time() - hours * 3600
        (lane / "out/run/build-broker/receipts").mkdir(parents=True, exist_ok=True)
        for relative in (".git/HEAD", ".git/logs/HEAD", "out/run/build-broker/receipts"):
            if (lane / relative).exists():
                os.utime(lane / relative, (stamp, stamp))

    def test_an_active_lease_gives_back_only_what_it_can_rebuild_once_its_commit_is_merged(self):
        merged = self.lane("merged", release=False)
        (merged / "out/wasm/debug").mkdir(parents=True)
        (merged / "out/wasm/debug/blob").write_bytes(b"w" * 8192)
        (merged / "out/review/s").mkdir(parents=True)
        (merged / "out/review/s/result.json").write_text("{}")
        (merged / "wip.txt").write_text("owner work")
        working = self.lane("working", release=False)
        unmerged = self.lane("unmerged", release=False)
        WORKSPACE.git(unmerged, "-c", "user.name=f", "-c", "user.email=f@example.invalid",
                      "commit", "--quiet", "--allow-empty", "-m", "lane only")
        warm = self.lane("warm", release=False)
        (warm / LIFECYCLE.OUTPUT_HOLD).parent.mkdir(parents=True, exist_ok=True)
        (warm / LIFECYCLE.OUTPUT_HOLD).touch()
        self.rest(merged, 30)
        self.rest(unmerged, 30)
        self.rest(warm, 30)
        self.rest(working, 2)
        # A status in passing rewrites the index; that is not work.
        WORKSPACE.git(merged, "status", "--porcelain")
        kinds = ["workspace_cargo_drop", "workspace_output_drop"]
        plan = self.plan(workspace_root=self.lanes, kinds=kinds)
        found = {(a["kind"], Path(a["workspace"]).name, a["reason"]) for a in plan["actions"]}
        reason = "lease_active_merged_idle_regenerable_cache"
        self.assertEqual(found, {("workspace_cargo_drop", "merged", reason),
                                 ("workspace_output_drop", "merged", reason)})
        kept = {Path(item["path"]).name: item["reason"] for item in plan["keeps"]}
        self.assertEqual((kept["working"], kept["unmerged"], kept["warm"]), ("lease_active",) * 3)
        self.assertEqual(self.apply(plan, kinds)["applied"], 2)
        self.assertFalse((merged / "out/cargo").exists() or (merged / "out/wasm").exists())
        self.assertEqual((merged / "wip.txt").read_text(), "owner work")
        self.assertTrue((merged / "out/review/s/result.json").is_file())
        lease = WORKSPACE.read_lease(merged, "merged")
        self.assertEqual(WORKSPACE.lease_state(lease, time.time()), "active")
        for lane in (working, unmerged, warm):
            self.assertTrue((lane / "out/cargo/debug/blob").exists())
        # Outside a cache-only plan an active lease still keeps the whole lane.
        (merged / "out/cargo/debug").mkdir(parents=True)
        full = self.plan(workspace_root=self.lanes)
        self.assertFalse([a for a in full["actions"] if a["kind"].startswith("workspace_")])

    def test_a_lane_that_resumed_work_after_the_plan_keeps_its_cache(self):
        lane = self.lane("resumed", release=False)
        self.rest(lane, 30)
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_cargo_drop"])
        self.assertEqual([a["kind"] for a in plan["actions"]], ["workspace_cargo_drop"])
        self.rest(lane, 0)
        result = self.apply(plan, ["workspace_cargo_drop"])
        self.assertEqual(result["applied"], 0)
        self.assertTrue((lane / "out/cargo/debug/blob").exists())

    def test_an_expired_lease_gives_back_cache_after_the_cache_rest_not_the_retire_wait(self):
        lane = self.lane("expired", release=False)
        path = lane / WORKSPACE.LEASE
        lease = json.loads(path.read_text())
        lease["lease_expires_at_unix"] = int(time.time()) - DAY
        path.write_text(json.dumps(lease))
        self.rest(lane, 30)
        WORKSPACE.git(lane, "status", "--porcelain")
        plan = self.plan(workspace_root=self.lanes, kinds=["workspace_cargo_drop"])
        self.assertEqual([(a["kind"], a["reason"]) for a in plan["actions"]],
                         [("workspace_cargo_drop", "inactive_regenerable_cache")])
        # The policy can ask for a longer rest, and rejects a value that is not hours.
        slow = LIFECYCLE.build_plan(self.source, dict(POLICY, cache_idle_hours=48), cwds=set(),
                                    workspace_root=self.lanes, kinds=["workspace_cargo_drop"])
        self.assertEqual(slow["actions"], [])
        self.assertIn("expired_recent_activity", {k["reason"] for k in slow["keeps"]})
        for wrong in (-1, True, "24", LIFECYCLE.MAX_CACHE_IDLE_HOURS + 1):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "cache_idle_hours"):
                LIFECYCLE.validate_policy(dict(POLICY, cache_idle_hours=wrong))
        # Retiring the lane itself still waits the full idle time.
        full = self.plan(workspace_root=self.lanes)
        self.assertFalse([a for a in full["actions"] if a["kind"].startswith("workspace_")])

    def test_a_planned_cache_is_kept_when_apply_finds_it_held_replaced_or_excluded(self):
        profile = self.source / "out/cargo/debug"
        old = self.cargo_unit(profile, "xtask", "a" * 16, 30)
        self.cargo_unit(profile, "xtask", "b" * 16, 1)
        kinds = ["cargo_stale_variant"]
        self.assertEqual(self.plan(kinds=kinds, excluded=[self.source / "out"])["actions"], [])
        plan = self.plan(kinds=kinds)
        self.assertEqual(len(plan["actions"]), 1)
        with LIFECYCLE.checkout_mutation_guard(self.source):
            held = self.apply(plan, kinds, name="held")
        self.assertEqual((held["applied"], held["kept"]), (0, 1))
        excluded = self.apply(dict(plan, excluded=[str(self.source / "out")]), kinds, name="excluded")
        self.assertEqual((excluded["applied"], excluded["kept"]), (0, 1))
        enough = self.apply(plan, kinds, name="enough", stop_when_available_bytes=1)
        self.assertEqual((enough["applied"], enough["free_space_target_reached"]), (0, True))
        self.assertTrue(all(path.exists() for path in old))
        old[1].write_bytes(b"new owner output")
        replaced = self.apply(plan, kinds, name="replaced")
        self.assertEqual((replaced["applied"], replaced["kept"]), (0, 1))
        self.assertEqual(old[1].read_bytes(), b"new owner output")
        external = self.root / "external"
        external.mkdir()
        (external / "keep").write_text("untouched")
        alias = self.source / "out/alias"
        alias.symlink_to(external)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "outside_scope"):
            LIFECYCLE.remove_tree(alias / "keep", self.source / "out")
        self.assertEqual((external / "keep").read_text(), "untouched")

    def test_unavailable_process_inventory_fails_closed(self):
        with mock.patch.object(subprocess, "run", return_value=
                               subprocess.CompletedProcess([], 1, stdout="", stderr="denied")):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "process_inventory_unavailable"):
                LIFECYCLE.process_cwds()

    def test_compression_deadline_removes_only_own_incomplete_temporary(self):
        cold = self.source / LIFECYCLE.COLD_ROOT
        token = LIFECYCLE.MAINTENANCE_DEADLINE.set(time.monotonic() - 1)
        try:
            with self.assertRaises(LIFECYCLE.MaintenanceDeadline):
                LIFECYCLE.store_object(cold, [b"keep original"])
        finally:
            LIFECYCLE.MAINTENANCE_DEADLINE.reset(token)
        self.assertEqual(list((cold / "tmp").iterdir()), [])

    def test_auto_config_cannot_enable_irreversible_kinds_and_lock_is_exclusive(self):
        self.enable()
        path = self.source / LIFECYCLE.AUTO_DIR / "auto.json"
        config = json.loads(path.read_text())
        config["kinds"] = list(LIFECYCLE.KINDS)
        path.write_text(json.dumps(config))
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "kinds_must_be_reversible"):
            LIFECYCLE.maintain(self.source, "budget-unmet", cwds=set())
        # A config enabled before newer reversible kinds existed keeps running
        # exactly the kinds it named.
        config["kinds"] = ["cargo_stale_variant", "workspace_cargo_drop"]
        config["workspace_root"] = str(self.lanes)
        path.write_text(json.dumps(config))
        lane = self.lane("closed")
        (lane / "out/images").mkdir(parents=True)
        (lane / "out/images/uefi.img").write_bytes(b"o" * 8192)
        record = LIFECYCLE.maintain(self.source, "flight-end", cwds=set())
        self.assertEqual(record["kinds"], ["cargo_stale_variant", "workspace_cargo_drop"])
        self.assertFalse((lane / "out/cargo").exists())
        self.assertTrue((lane / "out/images/uefi.img").exists())
        self.enable()
        import fcntl
        with open(self.source / LIFECYCLE.AUTO_DIR / "maintain.lock", "w") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            record = LIFECYCLE.maintain(self.source, "budget-unmet", cwds=set())
        self.assertEqual(record["skip_reason"], "maintenance_in_progress")
        with self.assertRaises(LIFECYCLE.LifecycleError):
            self.enable(flight_end_max_seconds=0)
        self.assertTrue(LIFECYCLE.disable_auto(self.source)["config_removed"])
        self.assertEqual(LIFECYCLE.maintain(self.source, "flight-end", cwds=set())["skip_reason"],
                         "auto_disabled")

    def test_deadline_stops_before_next_action_and_runs_are_bounded(self):
        self.session("referenced-session", 10)
        plan = self.plan()
        result = self.apply(plan, ["review_bulk_compress"], deadline=time.monotonic() - 1)
        self.assertEqual((result["applied"], result["deadline_reached"]), (0, True))
        runs = self.source / LIFECYCLE.AUTO_RUNS
        for index in range(LIFECYCLE.AUTO_RUNS_KEPT + 5):
            (runs / ("2026%04d" % index)).mkdir(parents=True)
        LIFECYCLE.prune_auto_runs(self.source)
        self.assertEqual(len(list(runs.iterdir())), LIFECYCLE.AUTO_RUNS_KEPT)
        self.assertFalse((runs / "20260000").exists())

    def test_budget_gate_runs_maintenance_only_when_unmet_and_remeasures(self):
        spec = importlib.util.spec_from_file_location(
            "storage_budget_for_lifecycle_test", SCRIPT.parent / "kagiroi_storage_budget.py")
        budget = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(budget)
        def observation(met):
            return {"budget_met": met, "allocated_block_sum_bytes": 10 if met else 20,
                    "remaining_budget_bytes": 1 if met else -1, "effect_class": "read_only_storage_query",
                    "deletion_performed": False}
        import io
        from contextlib import redirect_stdout
        for argv, observed, expected_calls, exit_code in (
                (["--limit-bytes", "100"], [False, True], 1, 0),
                (["--limit-bytes", "100", "--read-only"], [False], 0, 2),
                (["--limit-bytes", "100"], [True], 0, 0)):
            results = iter(observation(value) for value in observed)
            with mock.patch.object(sys, "argv", ["budget", *argv]), \
                    mock.patch.object(budget, "observe_budget", side_effect=lambda *a, **k: next(results)), \
                    mock.patch.object(budget, "unmet_maintenance",
                                      return_value={"performed": True, "applied": 3}) as run, \
                    redirect_stdout(io.StringIO()) as output:
                self.assertEqual(budget.main(), exit_code)
            self.assertEqual(run.call_count, expected_calls)
            record = json.loads(output.getvalue())
            if expected_calls:
                self.assertFalse(record["initial_observation"]["budget_met"])
                self.assertTrue(record["deletion_performed"])
                self.assertEqual(record["maintenance"]["applied"], 3)

    # --- #148: a released Task lane retires with its evidence references ---

    def task_lane(self, task, release=True, owner=None):
        owner = owner or "kagiroi-task:" + task
        name = "t-" + task[:12]
        # Retiring a Task needs an independent repository and real leases.
        # For its two tracked files a regular checkout costs fewer Git processes
        # than verifying APFS clones. Leave ordinary lane fixtures on auto.
        with mock.patch.object(WORKSPACE, "clone_working_tree_file", return_value=False):
            record = WORKSPACE.create_workspace(self.source, self.lanes, name, owner=owner,
                                                ttl_hours=1, copy_rootfs=False)
        lane = Path(record["workspace"])
        self.assertEqual(WORKSPACE.git(lane, "status", "--porcelain=v1", "--untracked-files=all"), "")
        (lane / "out/reactor/cycle").mkdir(parents=True)
        (lane / "out/reactor/cycle/record.json").write_text('{"gate": "ok"}\n')
        (lane / "out/cargo/debug").mkdir(parents=True)
        (lane / "out/cargo/debug/xtask").write_bytes(b"x" * 8192)
        # The candidate applied as data: uncommitted, as in a real Task lane.
        (lane / "docs/plan.md").write_text("candidate change\n")
        if release:
            WORKSPACE.update_lease(self.lanes, name, owner, "release")
        return lane, owner

    def task_evidence(self, task, lane, **extra):
        state = self.root / "state" / task
        state.mkdir(parents=True, exist_ok=True)
        record = {"artifacts": {"closeout": "out/reactor/cycle/record.json",
                                "never_written": "out/reactor/cycle/absent.json",
                                "escape": "out/../docs/plan.md", "elsewhere": "docs/plan.md"},
                  "binary": str(lane / "out/cargo/debug/xtask"), **extra}
        path = state / "development-cycle.json"
        path.write_text(json.dumps(record))
        return path

    def task_plan(self, lane, owner, evidence, **options):
        options.setdefault("cwds", set())
        return LIFECYCLE.build_plan(self.source, dict(POLICY), workspace_root=self.lanes,
                                    kinds=["task_lane_retire"], task_lane=lane, task_owner=owner,
                                    task_evidence=evidence, **options)

    def test_task_evidence_parent_swap_after_fd_pin_blocks_apply(self):
        lane, owner = self.task_lane("task-aliasrace")
        evidence = self.task_evidence("task-aliasrace", lane)
        original = evidence.read_bytes()
        inside = lane / "out/copied-evidence" / evidence.name
        inside.parent.mkdir()
        inside.write_bytes(original)
        plan = self.task_plan(lane, owner, [evidence])
        self.assertEqual(len(plan["actions"]), 1)
        saved_parent = evidence.parent.with_name("saved-before-race")
        original_open = os.open
        swapped = False

        def swap_before_file_open(path, flags, *args, **kwargs):
            nonlocal swapped
            if path == evidence.name and kwargs.get("dir_fd") is not None and not swapped:
                # The production helper already pinned the external parent.
                # Only inject the competing rename; all opens and lifecycle
                # planning/application still use their real implementations.
                evidence.parent.rename(saved_parent)
                evidence.parent.symlink_to(inside.parent, target_is_directory=True)
                swapped = True
            return original_open(path, flags, *args, **kwargs)

        with mock.patch.object(LIFECYCLE.os, "open", side_effect=swap_before_file_open):
            result = self.apply(plan, ["task_lane_retire"], name="apply-parent-race")
        self.assertTrue(swapped, "the race must occur after the evidence parent was pinned")
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        journal = self.source / "out/run/storage-lifecycle/apply-parent-race/journal.jsonl"
        self.assertIn("task_evidence_parent_changed",
                      [json.loads(line).get("reason") for line in journal.read_text().splitlines()])
        self.assertTrue(lane.exists())
        self.assertEqual(inside.read_bytes(), original)
        self.assertEqual((saved_parent / evidence.name).read_bytes(), original)

    def test_task_lane_is_kept_while_leased_owned_elsewhere_occupied_or_unrecorded(self):
        active, owner = self.task_lane("task-active01", release=False)
        plan = self.task_plan(active, owner, [self.task_evidence("task-active01", active)])
        self.assertEqual(plan["actions"], [])
        self.assertEqual(plan["keeps"][0]["reason"], "lease_active")
        lane, owner = self.task_lane("task-other001")
        evidence = self.task_evidence("task-other001", lane)
        alias = self.root / "evidence-alias"
        alias.symlink_to(lane / "out/reactor/cycle", target_is_directory=True)
        for task_owner, cwds, files, reason in (
                ("kagiroi-task:task-someone", set(), [evidence], "task_lane_owner_mismatch"),
                ("session-a", set(), [evidence], "task_lane_owner_invalid"),
                (owner, {str(lane / "out")}, [evidence], "process_cwd_inside_workspace"),
                (owner, set(), [lane / "out/reactor/cycle/record.json"],
                 "task_evidence_inside_lane"),
                (owner, set(), [alias / "record.json"], "task_evidence_inside_lane"),
                (owner, set(), [self.root / "state/none.json"], "task_evidence_unavailable"),
                (owner, set(), [], "task_evidence_required")):
            plan = self.task_plan(lane, task_owner, files, cwds=cwds)
            self.assertEqual(plan["actions"], [], reason)
            self.assertEqual(plan["keeps"][0]["reason"], reason)
        not_json = self.root / "state/task-other001/notes.txt"
        not_json.write_text("not json")
        plan = self.task_plan(lane, owner, [not_json])
        self.assertEqual(plan["keeps"][0]["reason"], "task_evidence_unreadable")
        # A lane of the workspace root that is not this source's is not retired.
        outside = self.root / "elsewhere"
        outside.mkdir()
        plan = self.task_plan(outside, owner, [evidence])
        self.assertEqual(plan["keeps"][0]["reason"], "task_lane_outside_root")
        self.assertTrue(lane.exists() and active.exists())

    def test_task_lane_changed_after_plan_is_kept(self):
        lane, owner = self.task_lane("task-change01")
        evidence = self.task_evidence("task-change01", lane)
        plan = self.task_plan(lane, owner, [evidence])
        (lane / "out/reactor/cycle/record.json").write_text('{"gate": "rewritten"}\n')
        result = self.apply(plan, ["task_lane_retire"], name="apply-reference")
        self.assertEqual(result["kept"], 1)
        self.assertTrue(lane.exists())
        plan = self.task_plan(lane, owner, [evidence])
        evidence.write_text(json.dumps({"artifacts": {}}))
        result = self.apply(plan, ["task_lane_retire"], name="apply-evidence")
        self.assertEqual(result["kept"], 1)
        journal = (self.source / "out/run/storage-lifecycle/apply-evidence/journal.jsonl")
        reasons = [json.loads(line).get("reason") for line in journal.read_text().splitlines()]
        self.assertIn("task_evidence_changed_keep", reasons)
        plan = self.task_plan(lane, owner, [evidence])
        result = self.apply(plan, ["task_lane_retire"], name="apply-occupied",
                            cwds={str(lane)})
        self.assertEqual(result["kept"], 1)
        self.assertTrue(lane.exists())

    def test_task_lane_holding_another_lanes_restore_object_is_kept(self):
        # PR #151 review: the Task lane served as the cold source of another
        # lane's bulk file; its store holds that stub's only restore object.
        lane, owner = self.task_lane("task-colda001")
        member = self.lane("member-b")
        payload = os.urandom(8192)
        original = member / "out/review/s/products/kernel.elf"
        original.parent.mkdir(parents=True)
        original.write_bytes(payload)
        plan = LIFECYCLE.build_plan(lane, dict(POLICY), self.lanes, cwds=set(),
                                    kinds=["workspace_bulk_compress"])
        self.apply_as(lane, plan, ["workspace_bulk_compress"], "task-lane-compress")
        stub = original.with_name(original.name + LIFECYCLE.STUB_SUFFIX)
        self.assertEqual(json.loads(stub.read_text())["cold_source"], str(lane))
        evidence = self.task_evidence("task-colda001", lane)
        plan = self.task_plan(lane, owner, [evidence])
        self.assertEqual(plan["actions"], [])
        self.assertEqual(plan["keeps"][0]["reason"], "workspace_cold_store_present")
        LIFECYCLE.restore(member, stub)
        self.assertEqual(original.read_bytes(), payload)
        # A store that appears after the plan stops the apply as well.
        other, other_owner = self.task_lane("task-coldb002")
        plan = self.task_plan(other, other_owner, [self.task_evidence("task-coldb002", other)])
        self.assertEqual(len(plan["actions"]), 1)
        objects = other / LIFECYCLE.COLD_ROOT / "objects/aa"
        objects.mkdir(parents=True)
        (objects / ("a" * 64 + ".gz")).write_bytes(b"object of another checkout")
        result = self.apply(plan, ["task_lane_retire"], name="apply-cold")
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertTrue((objects / ("a" * 64 + ".gz")).exists())

    def test_unresolved_gate_seed_claim_holds_the_task_lane_and_its_payload(self):
        # #239 P4 (review R259-2): the F3 state (a seed producer whose end is
        # confirmed by its original receipt, whose claim close cannot be
        # written yet) leaves the lane's retention pin. Whole-lane and payload
        # retirement keep the lane and the receipt while the pin exists,
        # whatever its bytes; a plan made before the pin appeared is refused
        # at apply. Once a formal claim close releases the pin the lane
        # retires, and the store beside the lanes is never touched.
        lane, owner = self.task_lane("task-seedpin01")
        evidence = self.task_evidence("task-seedpin01", lane)
        receipt = lane / "out/isolated-candidate/1-1/seed-1.supervisor.json"
        receipt.parent.mkdir(parents=True)
        receipt.write_text('{"original": true}')
        store = self.lanes / ".gate-target-seeds"
        (store / "intents").mkdir(parents=True)
        claim = store / "intents" / ("a" * 64 + ".1." + "b" * 64 + ".json")
        claim.write_text('{"claim": "held"}')
        planned_early = self.task_plan(lane, owner, [evidence])
        self.assertEqual(len(planned_early["actions"]), 1, planned_early["keeps"])
        pin = lane / SEED_CLAIM_PIN
        now = int(time.time())
        # A pin that cannot be looked up keeps the lane too: `.git/kagiroi`
        # unsearchable, or `.git` not a directory (#160 E11a §32.4, P1-1).
        def reasons():
            return LIFECYCLE.evaluate_task_lane(self.source, lane, owner, now, set(),
                                                allow_retained_payload=True)[1]
        self.assertNotIn("gate_seed_claim_pinned", reasons())
        os.chmod(lane / ".git/kagiroi", 0)
        try:
            self.assertEqual(reasons(), ["gate_seed_claim_pinned"])
        finally:
            os.chmod(lane / ".git/kagiroi", 0o700)
        (lane / ".git").rename(lane / "git-aside")
        (lane / ".git").write_bytes(b"")
        self.assertEqual(reasons(), ["gate_seed_claim_pinned"])
        (lane / ".git").unlink()
        (lane / "git-aside").rename(lane / ".git")
        for content in (b'{"schema": "kagiroi.gate_target_seed.lane_pin.v1"}', b"{", b""):
            pin.write_bytes(content)
            self.assertTrue(LIFECYCLE.seed_claim_present(lane))
            plan = self.task_plan(lane, owner, [evidence])
            self.assertEqual(plan["actions"], [])
            self.assertEqual(plan["keeps"][0]["reason"], "gate_seed_claim_pinned")
            for allow in (False, True):
                decision, reasons, _, _ = LIFECYCLE.evaluate_task_lane(
                    self.source, lane, owner, now, set(), allow_retained_payload=allow)
                self.assertEqual((decision, reasons), ("keep", ["gate_seed_claim_pinned"]))
            self.assertEqual(LIFECYCLE.evaluate_workspace(self.source, lane, dict(POLICY), now,
                                                          set()),
                             ("keep", ["gate_seed_claim_pinned"]))
        result = self.apply(planned_early, ["task_lane_retire"], name="apply-seed-pinned")
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertTrue(lane.exists() and receipt.exists() and claim.exists())
        self.assertNotIn(store, LIFECYCLE.discover_lanes(self.source, self.lanes))
        # The formal claim close released the pin: the lane retires, the
        # store's records stay.
        pin.unlink()
        self.assertFalse(LIFECYCLE.seed_claim_present(lane))
        plan = self.task_plan(lane, owner, [evidence])
        self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
        result = self.apply(plan, ["task_lane_retire"], name="apply-seed-released")
        self.assertEqual((result["applied"], result["kept"]), (1, 0))
        self.assertFalse(lane.exists())
        self.assertTrue(claim.exists())

    def test_task_lane_retire_is_planned_alone_and_never_automatic(self):
        lane, owner = self.task_lane("task-alone001")
        evidence = self.task_evidence("task-alone001", lane)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "plans_alone"):
            LIFECYCLE.build_plan(self.source, dict(POLICY), workspace_root=self.lanes,
                                 kinds=["task_lane_retire", "workspace_retire"], task_lane=lane,
                                 task_owner=owner, task_evidence=[evidence], cwds=set())
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "plans_alone"):
            LIFECYCLE.build_plan(self.source, dict(POLICY), workspace_root=self.lanes,
                                 kinds=["task_lane_retire"], cwds=set())
        # A plan without kinds examines every kind except this one.
        plan = self.plan(workspace_root=self.lanes)
        self.assertNotIn("task_lane_retire", plan["evaluated_kinds"])
        self.assertNotIn("task_lane_retire", LIFECYCLE.REVERSIBLE_KINDS)

    # --- #159 D2: explicit per-phase Task-lane work and elapsed bounds ---

    def task_budget(self, **changes):
        return {"max_hash_bytes": 16 * 1024 * 1024, "max_directory_entries": 10000,
                "max_seconds": 30, **changes}

    def test_task_budget_cli_requires_all_three_limits_and_only_task_kind(self):
        argv = ["apply", "--plan", "plan.json", "--plan-sha256", "0" * 64,
                "--kind", "task_lane_retire", "--artifact-dir", "out/apply"]
        import io
        from contextlib import redirect_stderr
        for missing in ("--max-hash-bytes", "--max-directory-entries", "--max-seconds"):
            limits = [item for name in ("--max-hash-bytes", "--max-directory-entries", "--max-seconds")
                      if name != missing for item in (name, "1")]
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as raised:
                LIFECYCLE.parse_arguments(argv + limits)
            self.assertEqual(raised.exception.code, 2)
        parsed = LIFECYCLE.parse_arguments(argv + ["--max-hash-bytes", "1",
                                                  "--max-directory-entries", "2", "--max-seconds", "3"])
        self.assertEqual((parsed.max_hash_bytes, parsed.max_directory_entries, parsed.max_seconds),
                         (1, 2, 3))
        self.assertIsNone(LIFECYCLE.parse_arguments(argv).max_hash_bytes)
        for kinds in (["workspace_retire"], ["task_lane_retire", "workspace_retire"]):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "task_lane_budget_kind_required"):
                with LIFECYCLE.task_lane_budget(kinds, **self.task_budget()):
                    self.fail("a mixed/non-Task budget must not start")

    def test_task_apply_tiny_limits_preserve_plan_and_save_blocked_journal_result(self):
        lane, owner = self.task_lane("task-applybound")
        evidence = self.task_evidence("task-applybound", lane)
        plan = self.task_plan(lane, owner, [evidence])
        before = evidence.read_bytes()
        for field in ("max_hash_bytes", "max_directory_entries", "max_seconds"):
            name = "tiny-" + field
            result = self.apply(plan, ["task_lane_retire"], name=name,
                                **self.task_budget(**{field: 0}))
            output = self.source / "out/run/storage-lifecycle" / name
            self.assertEqual(json.loads((output / "result.json").read_text()), result)
            journal = [json.loads(line) for line in (output / "journal.jsonl").read_text().splitlines()]
            self.assertEqual([item["phase"] for item in journal], ["blocked"])
            self.assertEqual((result["applied"], result["partial_effect_possible"]), (0, False))
            self.assertTrue(result["deadline_reached"] if field == "max_seconds"
                            else result["budget_exhausted"])
            saved_plan = output.parent / ("plan-" + name) / "plan.json"
            self.assertEqual(hashlib.sha256(saved_plan.read_bytes()).hexdigest(), result["plan_sha256"])
            self.assertTrue(lane.exists())
            self.assertEqual(evidence.read_bytes(), before)

    def test_task_walk_is_lazy_and_bounded_for_wide_and_deep_directories(self):
        wide, deep = self.root / "wide", self.root / "deep"
        wide.mkdir()
        deep.mkdir()
        for index in range(100):
            (wide / str(index)).write_text("keep")
        leaf = deep
        for _ in range(40):
            leaf = leaf / "d"
            leaf.mkdir()
        for root in (wide, deep):
            with LIFECYCLE.task_lane_budget(["task_lane_retire"], **self.task_budget(max_directory_entries=5)):
                with self.assertRaisesRegex(LIFECYCLE.MaintenanceBudgetExceeded, "directory_entries_exhausted"):
                    LIFECYCLE.allocated_bytes(root)
                self.assertEqual(LIFECYCLE.TASK_LANE_BUDGET.get()["directory_entries"], 5)
        self.assertEqual(len(list(wide.iterdir())), 100)
        self.assertTrue(leaf.exists())

    def listing(self, tree):
        """The listing of `tree` as a task_lane_retire plan records it."""
        _, raw, counts = LIFECYCLE.lane_inventory(tree)
        return LIFECYCLE.inventory_tokens(LIFECYCLE.inventory_record(raw, counts))

    def test_task_delete_entry_quota_stops_after_one_unlink_without_following_symlinks(self):
        tree = self.root / "bounded-delete"
        tree.mkdir()
        outside = self.root / "outside-delete"
        outside.write_text("never delete this")
        (tree / "alias").symlink_to(outside)
        (tree / "one").write_text("one")
        (tree / "two").write_text("two")
        tokens = self.listing(tree)
        with LIFECYCLE.task_lane_budget(["task_lane_retire"], **self.task_budget(max_directory_entries=2)):
            with self.assertRaises(LIFECYCLE.PartialDeletion) as raised:
                LIFECYCLE.remove_task_lane(tree, tokens)
            self.assertIsInstance(raised.exception.cause, LIFECYCLE.MaintenanceBudgetExceeded)
            self.assertEqual(raised.exception.removed, 1)
        self.assertEqual(len(list(tree.iterdir())), 2)
        self.assertEqual(outside.read_text(), "never delete this")

    # --- #195: the apply removes the lane from the listing its plan recorded ---

    def listed_tree(self, name):
        tree = self.root / name
        for directory in ("a/b", "c"):
            (tree / directory).mkdir(parents=True)
        for path in ("a/one", "a/b/two", "c/three", "four"):
            (tree / path).write_text(path)
        (tree / "link").symlink_to(self.root / ("outside-" + name))
        return tree

    def test_task_lane_removal_keeps_a_directory_changed_since_the_plan_for_a_later_plan(self):
        """#160 E11a: an apply removes only what its plan listed.  `a` gained
        an entry after the plan, so a listed name in it may be another file
        now: its files stay, its listed directory `a/b` (still the recorded
        one, unchanged) is removed, and `a` and the tree above it are left
        for a fresh plan, counted as deferred."""
        tree = self.listed_tree("changed")
        tokens = self.listing(tree)
        (tree / "a/late").write_text("written after the plan")
        with mock.patch.object(LIFECYCLE.os, "scandir", side_effect=AssertionError("listed again")), \
                LIFECYCLE.task_lane_budget(["task_lane_retire"], **self.task_budget()):
            summary = LIFECYCLE.remove_task_lane(tree, tokens)
        self.assertEqual(sorted(path.name for path in tree.rglob("*")), ["a", "late", "one"])
        self.assertEqual((tree / "a/late").read_text(), "written after the plan")
        self.assertEqual((tree / "a/one").read_text(), "a/one")
        self.assertEqual({key: summary[key] for key in ("removed_entries", "deferred_directories")},
                         {"removed_entries": 6, "deferred_directories": 2})

    def test_task_lane_removal_refuses_a_listed_directory_that_is_another_one_now(self):
        for replacement in ("directory", "symlink"):
            tree = self.root / ("replaced-" + replacement)
            (tree / "a").mkdir(parents=True)
            (tree / "a/one").write_text("planned")
            outside = self.root / ("outside-replaced-" + replacement)
            outside.mkdir()
            (outside / "one").write_text("never delete this")
            tokens = self.listing(tree)
            before = os.stat(tree)
            (tree / "a").rename(self.root / ("moved-" + replacement))
            if replacement == "directory":
                (tree / "a").mkdir()
                (tree / "a/one").write_text("not the planned directory")
            else:
                (tree / "a").symlink_to(outside, target_is_directory=True)
            # Even when the parent's mtime claims its listing is unchanged.
            os.utime(tree, ns=(before.st_atime_ns, before.st_mtime_ns))
            with LIFECYCLE.task_lane_budget(["task_lane_retire"], **self.task_budget()):
                with self.assertRaises((LIFECYCLE.LifecycleError, OSError)) as raised:
                    LIFECYCLE.remove_task_lane(tree, tokens)
            self.assertNotIsInstance(raised.exception, LIFECYCLE.PartialDeletion)
            if replacement == "directory":
                self.assertEqual(str(raised.exception), "task_lane_inventory_changed_keep")
                self.assertEqual((tree / "a/one").read_text(), "not the planned directory")
            self.assertEqual((outside / "one").read_text(), "never delete this")
            self.assertEqual((self.root / ("moved-" + replacement) / "one").read_text(), "planned")

    def test_task_lane_listing_is_checked_before_anything_is_removed(self):
        lane, owner = self.task_lane("task-listing01")
        evidence = self.task_evidence("task-listing01", lane)
        plan = self.task_plan(lane, owner, [evidence])
        inventory = plan["actions"][0]["inventory"]
        self.assertEqual((inventory["format"], inventory["encoding"]),
                         (LIFECYCLE.TASK_LANE_INVENTORY, "zlib+base64"))
        other = self.listed_tree("other-listing")
        _, raw, counts = LIFECYCLE.lane_inventory(other)
        for name, change in (
                ("missing", lambda item: item.pop("inventory")),
                ("digest", lambda item: item["inventory"].update(sha256="0" * 64)),
                ("size", lambda item: item["inventory"].update(bytes=inventory["bytes"] - 1)),
                ("counts", lambda item: item["inventory"].update(entries=inventory["entries"] + 1)),
                ("other", lambda item: item.update(
                    inventory=LIFECYCLE.inventory_record(raw, counts)))):
            changed = json.loads(json.dumps(plan))
            change(changed["actions"][0])
            result = self.apply(changed, ["task_lane_retire"], name="listing-" + name)
            self.assertEqual((result["applied"], result["kept"]), (0, 1), name)
            self.assertFalse(result["partial_effect_possible"], name)
            journal = self.source / "out/run/storage-lifecycle" / ("listing-" + name) / "journal.jsonl"
            reasons = [json.loads(line).get("reason") for line in journal.read_text().splitlines()]
            self.assertIn("task_lane_inventory_changed_keep" if name == "other"
                          else "task_lane_inventory_invalid_replan", reasons, name)
            self.assertTrue(lane.exists(), name)
        result = self.apply(plan, ["task_lane_retire"], name="listing-good")
        self.assertEqual((result["applied"], result["kept"]), (1, 0))
        self.assertFalse(lane.exists())

    # --- #160 E11a: a lane larger than one plan retires over several passes ---

    def lane_entries(self, lane):
        """Every entry under the lane and the lane itself, links not followed."""
        if not lane.exists():
            return 0
        count = 1
        for _, directories, files in os.walk(lane, followlinks=False):
            count += len(directories) + len(files)
        return count

    def big_task_lane(self, task, files=240):
        lane, owner = self.task_lane(task)
        # As in a lane its broker has built in: the apply guard's lock exists.
        (lane / ".git/kagiroi/build-broker").mkdir(parents=True, exist_ok=True)
        (lane / ".git/kagiroi/build-broker/scheduler-v2.lock").touch()
        for index in range(files):
            directory = lane / "out/cargo/debug/deps" / ("d%02d" % (index % 12))
            directory.mkdir(parents=True, exist_ok=True)
            (directory / ("unit-%03d.rlib" % index)).write_bytes(b"u" * 512)
        return lane, owner, self.task_evidence(task, lane)

    def journal_records(self, name):
        path = self.source / "out/run/storage-lifecycle" / name / "journal.jsonl"
        return path, [json.loads(line) for line in path.read_text().splitlines()]

    def pending_tail(self, name):
        """The journal of apply `name` when it started a tail and did not end it."""
        path, records = self.journal_records(name)
        phases = [record["phase"] for record in records]
        if "tail_intent" in phases and "tail_done" not in phases:
            return path, hashlib.sha256(path.read_bytes()).hexdigest()
        return None

    def retire_in_passes(self, lane, owner, evidence, prefix, budget=None, before_apply=None,
                         limit=40):
        """Plan and apply, as a maintenance pass does, until the lane is gone;
        a pass whose apply left a tail continues it from that journal."""
        passes, tail = [], None
        budget = budget or self.task_budget()
        for number in range(limit):
            name = "%s-%02d" % (prefix, number)
            plan = self.task_plan(lane, owner, [evidence], task_tail=tail, **budget)
            if not plan["actions"]:
                passes.append({"plan": plan, "result": None})
                break
            if before_apply is not None:
                before_apply(number, plan)
            result = self.apply(plan, ["task_lane_retire"], name=name, **budget)
            passes.append({"plan": plan, "result": result, "name": name})
            if not lane.exists():
                break
            tail = self.pending_tail(name) or (tail if result.get("tail") == "pending" else None)
        return passes

    def test_a_partial_listing_is_valid_only_when_it_says_so(self):
        tree = self.listed_tree("partial-grammar")
        with LIFECYCLE.task_lane_budget(["task_lane_retire"], **self.task_budget()):
            _, raw, counts = LIFECYCLE.lane_inventory(tree, 3)
        self.assertFalse(counts["complete"])
        self.assertIn(b"p", raw.split(b"\0"))
        record = LIFECYCLE.inventory_record(raw, counts)
        tokens = LIFECYCLE.inventory_tokens(record)
        forged = dict(record, complete=True)
        with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "task_lane_inventory_invalid_replan"):
            LIFECYCLE.inventory_tokens(forged)
        before = {path.name for path in tree.rglob("*")}
        summary = LIFECYCLE.remove_task_lane(tree, tokens)
        self.assertTrue(tree.exists())
        self.assertEqual(summary["deferred_directories"], 0)
        after = {path.name for path in tree.rglob("*")}
        self.assertEqual(len(before - after), summary["removed_entries"])

    def test_budget_deadline_and_killed_applies_resume_from_what_is_left(self):
        """Acceptance 2: after an apply stopped by its entry budget, by its
        deadline, and killed outright part way, a fresh plan goes on from
        what is left; the removed counts recorded by the passes plus what
        the killed apply removed (counted from the disk, since it recorded
        nothing) add up to the lane's entries, and the lane retires."""
        lane, owner, evidence = self.big_task_lane("task-stops001", files=120)
        initial = self.lane_entries(lane)
        removed_by_records = 0

        plan = self.task_plan(lane, owner, [evidence], **self.task_budget())
        result = self.apply(plan, ["task_lane_retire"], name="stop-budget",
                            **self.task_budget(max_directory_entries=350))
        self.assertTrue(result["budget_exhausted"])
        self.assertTrue(result["partial_effect_possible"])
        self.assertGreater(result["removed_entries"], 0)
        self.assertTrue(result["lane_remaining"])
        removed_by_records += result["removed_entries"]
        self.assertEqual(self.lane_entries(lane), initial - removed_by_records)

        plan = self.task_plan(lane, owner, [evidence], **self.task_budget())
        clock, unlinks, unlink = [100.0], [], os.unlink

        def expire_after_some(path, *args, **kwargs):
            outcome = unlink(path, *args, **kwargs)
            if kwargs.get("dir_fd") is not None:
                unlinks.append(path)
                if len(unlinks) == 10:
                    clock[0] = 131.0
            return outcome
        with mock.patch.object(LIFECYCLE.time, "monotonic", side_effect=lambda: clock[0]), \
                mock.patch.object(LIFECYCLE.os, "unlink", side_effect=expire_after_some):
            result = self.apply(plan, ["task_lane_retire"], name="stop-deadline",
                                **self.task_budget())
        self.assertTrue(result["deadline_reached"])
        self.assertGreaterEqual(result["removed_entries"], 10)  # and the directories emptied
        removed_by_records += result["removed_entries"]
        self.assertEqual(self.lane_entries(lane), initial - removed_by_records)

        plan = self.task_plan(lane, owner, [evidence], **self.task_budget())
        path, digest = self.write_plan(plan, "plan-stop-kill")
        before_kill = self.lane_entries(lane)
        child = os.fork()
        if child == 0:  # pragma: no cover - the killed apply
            count = [0]

            def die_part_way(name, *args, **kwargs):
                unlink(name, *args, **kwargs)
                count[0] += 1
                if count[0] == 7:
                    os.kill(os.getpid(), 9)
            try:
                with mock.patch.object(LIFECYCLE.os, "unlink", side_effect=die_part_way):
                    LIFECYCLE.apply_plan(self.source, path, digest, ["task_lane_retire"],
                                         self.source / "out/run/storage-lifecycle/stop-kill",
                                         cwds=set(), **self.task_budget())
            finally:
                os._exit(3)
        _, status = os.waitpid(child, 0)
        self.assertTrue(os.WIFSIGNALED(status))
        self.assertFalse((self.source / "out/run/storage-lifecycle/stop-kill/result.json").exists())
        killed = before_kill - self.lane_entries(lane)
        self.assertGreaterEqual(killed, 7)  # seven unlinks and the directories emptied
        for identity in (WORKSPACE.MANIFEST, WORKSPACE.LEASE):
            self.assertTrue((lane / identity).is_file())

        passes = self.retire_in_passes(lane, owner, evidence, "after-stops")
        self.assertFalse(lane.exists())
        self.assertEqual(removed_by_records + killed
                         + sum(item["result"]["removed_entries"] for item in passes), initial)

    def test_unplanned_additions_replacements_and_lease_changes_are_not_removed(self):
        """Acceptance 3 and invariant 2: what appears after the plan (a new
        file or directory, a listed name replaced by another inode) is never
        removed, and a lease renewed or reacquired after the plan keeps the
        whole lane."""
        lane, owner, evidence = self.big_task_lane("task-unplan01", files=24)
        plan = self.task_plan(lane, owner, [evidence])
        target = lane / "out/cargo/debug/deps/d00"
        listed = sorted(target.iterdir())[0]
        (target / "added-after-plan").write_text("new")
        (lane / "out/new-directory").mkdir()
        (lane / "out/new-directory/inside").write_text("new")
        replacement = lane / "out/cargo/debug/deps/d01" / "replacement"
        replacement.write_text("another inode")
        replaced = sorted(path for path in (lane / "out/cargo/debug/deps/d01").iterdir()
                          if path.name != "replacement")[0]
        os.replace(replacement, replaced)
        swapped = lane / "out/cargo/debug/deps/d02"
        swapped.rename(lane / "out/cargo/debug/deps/d02-moved")
        swapped.mkdir()
        (swapped / "not-planned").write_text("another directory")
        result = self.apply(plan, ["task_lane_retire"], name="unplanned")
        self.assertTrue(result["lane_remaining"])
        self.assertGreater(result["removed_entries"], 0)
        self.assertGreater(result["deferred_directories"], 0)
        self.assertEqual((target / "added-after-plan").read_text(), "new")
        self.assertTrue(listed.exists())
        self.assertEqual((lane / "out/new-directory/inside").read_text(), "new")
        self.assertEqual(replaced.read_text(), "another inode")
        self.assertEqual((swapped / "not-planned").read_text(), "another directory")
        for identity in (WORKSPACE.MANIFEST, WORKSPACE.LEASE):
            self.assertTrue((lane / identity).is_file())

        for change in ("generation", "reacquired"):
            plan = self.task_plan(lane, owner, [evidence])
            self.assertEqual(len(plan["actions"]), 1, change)
            before = self.lane_entries(lane)
            # The lane's Git is part removed: write the lease as its owner does.
            lease = json.loads((lane / WORKSPACE.LEASE).read_text())
            now = int(time.time())
            WORKSPACE.write_lease(lane, WORKSPACE.lease_record(
                lane.name, owner, "released" if change == "generation" else "active",
                now + (0 if change == "generation" else 3600), lease["generation"] + 1, now))
            result = self.apply(plan, ["task_lane_retire"], name="lease-" + change)
            self.assertEqual((result["applied"], result["kept"], result["removed_entries"]),
                             (0, 1, 0), change)
            self.assertEqual(self.lane_entries(lane), before, change)
            self.assertTrue(result["no_progress"].startswith("task_lane_retire_no_progress:"))

    def test_a_tail_stopped_between_any_two_removals_is_continued_to_retired(self):
        """Acceptance 4: the skeleton's removal (the tail) is made durable as
        `tail_intent` before it starts.  Stopped before it starts, around the
        manifest and the lease, before the scheduler lock or before the lane's
        root, a fresh plan no longer
        recognises the lane, and the plan made from that journal continues
        the tail to `retired`.  A skeleton that is not the recorded one, or a
        lane that holds anything else, is held and nothing is removed."""
        skeleton = len(LIFECYCLE.lane_skeleton())
        lock = LIFECYCLE.lane_skeleton().index(LIFECYCLE.SCHEDULER_LOCK)
        for stop_after in sorted({0, 2, 3, lock, skeleton - 1}):
            with self.subTest(stop_after=stop_after):
                task = "task-tail%04d" % stop_after
                lane, owner = self.task_lane(task)
                (lane / ".git/kagiroi/build-broker").mkdir(parents=True, exist_ok=True)
                evidence = self.task_evidence(task, lane)
                plan = self.task_plan(lane, owner, [evidence], **self.task_budget())
                original = LIFECYCLE.remove_skeleton
                calls = [0]

                def stop_part_way(entry, entries, note=None):
                    real = (os.unlink, os.rmdir)

                    def counted(function):
                        def call(*args, **kwargs):
                            if calls[0] == stop_after:
                                raise LIFECYCLE.MaintenanceDeadline("maintenance_deadline_reached")
                            calls[0] += 1
                            return function(*args, **kwargs)
                        return call
                    with mock.patch.object(LIFECYCLE.os, "unlink", side_effect=counted(real[0])), \
                            mock.patch.object(LIFECYCLE.os, "rmdir", side_effect=counted(real[1])):
                        return original(entry, entries, note)
                name = "tail-stop-%d" % stop_after
                with mock.patch.object(LIFECYCLE, "remove_skeleton", side_effect=stop_part_way):
                    result = self.apply(plan, ["task_lane_retire"], name=name,
                                        **self.task_budget())
                self.assertEqual((result["applied"], result["kept"]), (0, 1))
                self.assertEqual(result["tail"], "pending")
                self.assertTrue(result["lane_remaining"])
                self.assertTrue(lane.exists())
                tail = self.pending_tail(name)
                self.assertIsNotNone(tail)
                if stop_after >= 3:  # The manifest is gone: no fresh plan names the lane.
                    fresh = self.task_plan(lane, owner, [evidence])
                    self.assertEqual(fresh["actions"], [])
                if stop_after == 2:
                    # Something else appears: the tail is held, nothing removed.
                    (lane / "late-arrival").write_text("x")
                    held = self.task_plan(lane, owner, [evidence], task_tail=tail)
                    self.assertEqual(held["keeps"][0]["reason"], "task_lane_tail_identity_changed")
                    (lane / "late-arrival").unlink()
                continued = self.task_plan(lane, owner, [evidence], task_tail=tail,
                                           **self.task_budget())
                (item,) = continued["actions"]
                self.assertEqual(len(item["tail"]["remaining"]), skeleton - stop_after)
                result = self.apply(continued, ["task_lane_retire"], name=name + "-continued",
                                    **self.task_budget())
                self.assertEqual((result["applied"], result["lane_remaining"], result["tail"]),
                                 (1, False, "done"))
                self.assertEqual(result["removed_entries"], skeleton - stop_after)
                self.assertFalse(lane.exists())
                _, records = self.journal_records(name + "-continued")
                # §32.5: the entries gone before it recorded found gone, then
                # each removal of what was left.
                self.assertEqual([record["phase"] for record in records],
                                 ["intent", "tail_resume_intent"]
                                 + ["tail_step"] * skeleton
                                 + ["tail_done", "done"])
                steps = [record for record in records if record["phase"] == "tail_step"]
                self.assertEqual([record.get("state") for record in steps],
                                 ["absent"] * stop_after + [None] * (skeleton - stop_after))

    def test_a_tail_continuation_holds_the_lane_lock(self):
        """#160 E11a review 5 (orphan): a continuation of the tail holds the
        lane's scheduler lock while it removes, as an apply does under its
        guard; while another process holds it, the continuation removes
        nothing and is kept (`scheduler_busy_keep`)."""
        lane, owner = self.task_lane("task-taillock")
        lock_path = lane / ".git/kagiroi/build-broker/scheduler-v2.lock"
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        lock_path.touch()
        evidence = self.task_evidence("task-taillock", lane)
        plan = self.task_plan(lane, owner, [evidence], **self.task_budget())

        def stop_first(entry, entries, note=None):
            raise LIFECYCLE.MaintenanceDeadline("maintenance_deadline_reached")
        with mock.patch.object(LIFECYCLE, "remove_skeleton", side_effect=stop_first):
            self.apply(plan, ["task_lane_retire"], name="tail-lock", **self.task_budget())
        tail = self.pending_tail("tail-lock")
        self.assertIsNotNone(tail)
        continued = self.task_plan(lane, owner, [evidence], task_tail=tail,
                                   **self.task_budget())
        self.assertEqual(len(continued["actions"]), 1)
        held = os.open(lock_path, os.O_RDONLY)
        try:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            kept = self.apply(continued, ["task_lane_retire"], name="tail-lock-continued",
                              **self.task_budget())
        finally:
            os.close(held)
        self.assertEqual((kept["applied"], kept["kept"]), (0, 1))
        self.assertTrue(lock_path.exists())
        _, records = self.journal_records("tail-lock-continued")
        self.assertEqual(records[-1]["reason"], "scheduler_busy_keep")
        done = self.apply(continued, ["task_lane_retire"], name="tail-lock-again",
                          **self.task_budget())
        self.assertEqual((done["applied"], done["tail"]), (1, "done"))
        self.assertFalse(lane.exists())
        # The lock covers every other removal of the lane's identity: its own
        # file goes after the manifest and the lease.
        _, records = self.journal_records("tail-lock-again")
        steps = [record["path"] for record in records if record["phase"] == "tail_step"]
        lock_step = steps.index(str(lock_path.relative_to(lane)))
        self.assertGreater(lock_step, steps.index(str(WORKSPACE.MANIFEST)))
        self.assertGreater(lock_step, steps.index(str(WORKSPACE.LEASE)))

    def test_a_tail_whose_skeleton_was_replaced_is_held(self):
        lane, owner = self.task_lane("task-tailswap")
        evidence = self.task_evidence("task-tailswap", lane)
        plan = self.task_plan(lane, owner, [evidence])
        real = os.unlink

        def stop_at_lease(name, *args, **kwargs):
            if os.fsdecode(name) == WORKSPACE.LEASE.name:
                raise OSError(errno.EINTR, "interrupted")
            return real(name, *args, **kwargs)
        with mock.patch.object(LIFECYCLE.os, "unlink", side_effect=stop_at_lease):
            result = self.apply(plan, ["task_lane_retire"], name="tail-swap")
        self.assertEqual(result["tail"], "pending")
        tail = self.pending_tail("tail-swap")
        lease = lane / WORKSPACE.LEASE
        data = lease.read_bytes()
        lease.unlink()
        lease.write_bytes(data)  # Same name and bytes, another inode.
        held = self.task_plan(lane, owner, [evidence], task_tail=tail)
        self.assertEqual(held["keeps"][0]["reason"], "task_lane_tail_identity_changed")
        self.assertTrue(lease.is_file())

    def test_a_killed_tail_is_continued_from_its_journal(self):
        lane, owner = self.task_lane("task-tailkill")
        evidence = self.task_evidence("task-tailkill", lane)
        plan = self.task_plan(lane, owner, [evidence])
        path, digest = self.write_plan(plan, "plan-tail-kill")
        child = os.fork()
        if child == 0:  # pragma: no cover - the killed apply
            real = os.unlink

            def die_after_manifest(name, *args, **kwargs):
                real(name, *args, **kwargs)
                if os.fsdecode(name) == WORKSPACE.MANIFEST.name:
                    os.kill(os.getpid(), 9)
            try:
                with mock.patch.object(LIFECYCLE.os, "unlink", side_effect=die_after_manifest):
                    LIFECYCLE.apply_plan(self.source, path, digest, ["task_lane_retire"],
                                         self.source / "out/run/storage-lifecycle/tail-kill",
                                         cwds=set())
            finally:
                os._exit(3)
        _, status = os.waitpid(child, 0)
        self.assertTrue(os.WIFSIGNALED(status))
        self.assertFalse((lane / WORKSPACE.MANIFEST).exists())
        self.assertTrue((lane / WORKSPACE.LEASE).exists())
        self.assertEqual(self.task_plan(lane, owner, [evidence])["keeps"][0]["reason"],
                         "task_lane_manifest_invalid")
        tail = self.pending_tail("tail-kill")
        continued = self.task_plan(lane, owner, [evidence], task_tail=tail)
        result = self.apply(continued, ["task_lane_retire"], name="tail-kill-continued")
        self.assertEqual((result["lane_remaining"], result["tail"]), (False, "done"))
        self.assertFalse(lane.exists())
        # §32.5 (P1-B): the manifest, removed by the killed apply before its
        # record, is recorded found gone by the continuation, so that the
        # tail's journals show every entry (the runtime's completion).
        _, records = self.journal_records("tail-kill-continued")
        manifest = os.fsdecode(os.path.join(*LIFECYCLE.lane_skeleton()[0]))
        self.assertIn({"phase": "tail_step", "path": manifest, "state": "absent"},
                      [{key: record.get(key) for key in ("phase", "path", "state")}
                       for record in records])

    def test_a_retention_index_or_lock_keeps_every_entry_on_every_pass(self):
        """Acceptance 5 and invariant 3: a lane holding the gate-reuse
        retention index or its lock (#195) is kept by every plan and every
        apply, including one whose plan was made before the pin appeared,
        and loses no entry."""
        lane, owner, evidence = self.big_task_lane("task-pinned01", files=600)
        first = self.retire_in_passes(lane, owner, evidence, "pre-pin", limit=1,
                                      budget=self.task_budget(max_directory_entries=1000))
        self.assertTrue(first[0]["result"]["lane_remaining"])
        for name in ("gate-reuse-pins.v1.json", "gate-reuse-pins.lock"):
            with self.subTest(pin=name):
                plan = self.task_plan(lane, owner, [evidence])
                pin = lane / ".git/kagiroi" / name
                pin.write_text("{}")
                before = self.lane_entries(lane)
                result = self.apply(plan, ["task_lane_retire"], name="pinned-" + name)
                self.assertEqual((result["applied"], result["removed_entries"]), (0, 0))
                _, records = self.journal_records("pinned-" + name)
                self.assertIn("gate_reuse_evidence_pinned", records[-1]["reason"])
                held = self.task_plan(lane, owner, [evidence])
                self.assertEqual((held["actions"], held["keeps"][0]["reason"]),
                                 ([], "gate_reuse_evidence_pinned"))
                self.assertEqual(self.lane_entries(lane), before)
                pin.unlink()

    @unittest.skipUnless(sys.platform == "darwin", "measured on macOS APFS only")
    def test_an_apply_whose_root_is_replaced_after_its_check_is_not_done(self):
        """#160 E11a §32.5 (PR #258 re-review P1-A), the apply going on: after
        every check of the root and right before its rmdir, the root is
        renamed away and another directory made under the name the rmdir
        takes.  The original root is left (moved away), and the apply
        records no removal of it, no `tail_done` and no cold release."""
        lane, owner = self.task_lane("task-rootswap")
        evidence = self.task_evidence("task-rootswap", lane)
        plan = self.task_plan(lane, owner, [evidence])
        recorded = os.lstat(lane)
        recorded = (recorded.st_dev, recorded.st_ino)
        moved, swapped = self.lanes / "moved-after-check", []
        rmdir = TaskLaneTailRootTests.replace_before_rmdir(
            self, self.lanes, lane, recorded, moved, swapped)
        with mock.patch.object(LIFECYCLE.os, "rmdir", side_effect=rmdir):
            result = self.apply(plan, ["task_lane_retire"], name="root-swapped")
        self.assertEqual(len(swapped), 1)
        _, records = self.journal_records("root-swapped")
        phases = [record["phase"] for record in records]
        self.assertIn("tail_intent", phases)
        self.assertFalse(any(record["phase"] == "tail_step" and record["path"] == ""
                             for record in records))
        self.assertNotIn("tail_done", phases)
        self.assertEqual((result["applied"], result["kept"], result["tail"]), (0, 1, "pending"))
        self.assertFalse(result.get("cold_release_recorded", False))
        self.assertEqual(records[-1]["reason"], "task_lane_tail_root_unlink_unconfirmed")
        self.assertEqual((os.lstat(moved).st_dev, os.lstat(moved).st_ino), recorded)

    # --- #160 E11a review (be0bdb2) ---------------------------------------

    def test_a_directory_on_another_filesystem_is_never_entered(self):
        """Review 7: a directory of the lane on another device (a mount) keeps
        the lane at plan time, and a removal refuses to enter one."""
        lane, owner = self.task_lane("task-mountpt1")
        evidence = self.task_evidence("task-mountpt1", lane)
        mount = lane / "out/mounted"
        mount.mkdir()
        (mount / "foreign").write_text("on another filesystem")
        real_stat, real_fstat = os.stat, os.fstat
        target = os.lstat(mount)

        class OtherDevice:
            def __init__(self, st):
                self._st = st

            def __getattr__(self, name):
                return getattr(self._st, name)

            @property
            def st_dev(self):
                return self._st.st_dev + 1

        def other_device(st):
            return OtherDevice(st)

        def fake_stat(path, *args, **kwargs):
            st = real_stat(path, *args, **kwargs)
            return other_device(st) if (st.st_dev, st.st_ino) == (target.st_dev, target.st_ino) else st

        def fake_fstat(descriptor):
            st = real_fstat(descriptor)
            return other_device(st) if (st.st_dev, st.st_ino) == (target.st_dev, target.st_ino) else st
        with mock.patch.object(LIFECYCLE.os, "stat", side_effect=fake_stat):
            plan = self.task_plan(lane, owner, [evidence])
        self.assertEqual(plan["keeps"][0]["reason"], "task_lane_crosses_filesystem")
        # A listing that recorded the mount as it is: the removal still
        # refuses to enter it.
        foreign = LIFECYCLE.directory_identity(os.lstat(mount))
        tokens = [LIFECYCLE.directory_identity(other_device(os.lstat(mount)))
                  if token == foreign else token for token in self.listing(lane / "out")]
        with mock.patch.object(LIFECYCLE.os, "fstat", side_effect=fake_fstat):
            with self.assertRaisesRegex(LIFECYCLE.LifecycleError, "task_lane_crosses_filesystem"):
                LIFECYCLE.remove_task_lane(lane / "out", tokens)
        self.assertEqual((mount / "foreign").read_text(), "on another filesystem")

    def test_referenced_files_are_hashed_once_and_compared_by_identity_after(self):
        """Review 8: the first plan hashes a referenced file; a plan given that
        plan as its baseline keeps the digest of a file that is still the
        recorded one without reading it, and hashes one that changed; an
        apply checks references by identity only; a file larger than the
        bytes the scope can spare is recorded as `unmeasured_size_bound`."""
        lane, owner = self.task_lane("task-baseline")
        evidence = self.task_evidence("task-baseline", lane)
        first = self.task_plan(lane, owner, [evidence])
        path, digest = self.write_plan(first, "plan-baseline-first")
        record = lane / "out/reactor/cycle/record.json"
        record.write_text('{"gate": "changed"}\n')
        hashed = []
        real = LIFECYCLE.file_sha256

        def counted(target):
            hashed.append(os.path.relpath(target, lane))
            return real(target)
        with mock.patch.object(LIFECYCLE, "file_sha256", side_effect=counted):
            second = self.task_plan(lane, owner, [evidence], task_baseline=(path, digest))
        self.assertEqual(hashed, ["out/reactor/cycle/record.json"])
        references = {item["path"]: item for item in second["actions"][0]["references"]}
        self.assertEqual(references["out/cargo/debug/xtask"]["digest"], "first_plan")
        self.assertEqual(references["out/cargo/debug/xtask"]["sha256"],
                         {item["path"]: item for item in first["actions"][0]["references"]}
                         ["out/cargo/debug/xtask"]["sha256"])
        self.assertEqual(references["out/reactor/cycle/record.json"]["digest"], "measured")
        with mock.patch.object(LIFECYCLE, "file_sha256",
                               side_effect=AssertionError("an apply never hashes references")):
            result = self.apply(second, ["task_lane_retire"], name="baseline-apply")
        self.assertEqual(result["lane_remaining"], False)
        # The verification's plan that kept the lane (no action) is no baseline:
        # the plan goes on, measures every file and records the rejection.
        lane, owner = self.task_lane("task-bigref01")
        (lane / "out/cargo/debug/xtask").write_bytes(b"x" * (4 * 1024 * 1024))
        evidence = self.task_evidence("task-bigref01", lane)
        plan = self.task_plan(lane, owner, [evidence], **self.task_budget(
            max_hash_bytes=8 * 1024 * 1024))
        big = {item["path"]: item for item in plan["actions"][0]["references"]}["out/cargo/debug/xtask"]
        self.assertEqual(big["digest"], "unmeasured_size_bound")
        self.assertNotIn("sha256", big)
        path, digest = self.write_plan({"schema": LIFECYCLE.PLAN_SCHEMA, "actions": [], "keeps": [
            {"path": str(lane), "reason": "process_cwd_inside_workspace"}]}, "plan-keep-baseline")
        (item,) = self.task_plan(lane, owner, [evidence], task_baseline=(path, digest))["actions"]
        self.assertEqual(item["reference_baseline"]["rejected"], "task_lane_reference_baseline_invalid")
        self.assertEqual({ref.get("digest") for ref in item["references"] if ref["state"] == "file"},
                         {"measured"})

    def test_a_replaced_file_where_the_guard_creates_names_is_not_removed(self):
        """Review 10: in `.git/kagiroi`, where the apply guard creates its
        directory, a file is listed with its identity; one replaced after the
        plan (same name, another inode) survives even though the directory's
        names are exactly the listed ones and the guard's."""
        lane, owner = self.task_lane("task-guardswp")
        evidence = self.task_evidence("task-guardswp", lane)
        note = lane / ".git/kagiroi/notes.json"
        note.write_text("planned")
        self.assertFalse((lane / ".git/kagiroi/build-broker").exists())
        plan = self.task_plan(lane, owner, [evidence])
        replacement = lane / ".git/kagiroi/notes.json.new"
        replacement.write_text("another inode")
        os.replace(replacement, note)
        result = self.apply(plan, ["task_lane_retire"], name="guard-swap")
        self.assertTrue(result["lane_remaining"])
        self.assertEqual(note.read_text(), "another inode")
        self.assertGreater(result["removed_entries"], 0)

    # --- #195 PR2c: the xtask origin store and placements -------------------
    # The store and placement files are written here in the lane brokers'
    # exact on-disk forms (tools/kagiroi_broker/src/prebuilt/origin.rs and
    # placement.rs); the broker's own tests cover their writers.

    def xtask_store(self):
        store = self.lanes / ".xtask-origins"
        store.mkdir(mode=0o700, parents=True)
        (store / "claims").mkdir(mode=0o700)
        return store

    def xtask_write(self, path, value, mode=0o600):
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        path.write_bytes(LIFECYCLE.canonical(value) + b"\n")
        os.chmod(path, mode)

    def xtask_origin(self, store, key, generation=1):
        origin = store / key
        origin.mkdir(mode=0o700)
        (origin / "xtask").write_bytes(b"x" * 8192)
        os.chmod(origin / "xtask", 0o500)
        self.xtask_write(origin / "origin.json", {"schema": "fixture.origin", "key": key}, 0o400)
        self.xtask_write(store / "claims" / (key + ".json"), {
            "schema": LIFECYCLE.XTASK_CLAIM_SCHEMA, "key": key, "generation": generation,
            "nonce": "e" * 64})
        return origin

    def xtask_pin(self, store, key, checkout, epoch=1, nonce="c" * 64):
        st = os.lstat(checkout)
        pin = {"schema": LIFECYCLE.XTASK_PIN_SCHEMA, "key": key,
               "consumer": {"checkout_root": str(checkout), "device": st.st_dev,
                            "inode": st.st_ino},
               "lease_epoch": epoch, "owner_nonce": nonce}
        name = hashlib.sha256(os.fsencode(str(checkout))).hexdigest() + ".json"
        self.xtask_write(store / "pins" / key / name, pin)
        return store / "pins" / key / name

    def placed_lane(self, task, store, key, release=True, controller=False):
        """A Task lane whose xtask the lane broker placed from `key`."""
        lane, owner = self.task_lane(task, release=release)
        placed, pointer_path = (LIFECYCLE.CONTROLLER_PLACED, LIFECYCLE.CONTROLLER_POINTER) if controller else (LIFECYCLE.XTASK_PLACED, LIFECYCLE.XTASK_POINTER)
        binary = lane / placed
        if controller:
            # The controller has its own Cargo profile directory (#195 R1).
            binary.parent.mkdir(parents=True, exist_ok=True)
            (lane / LIFECYCLE.XTASK_PLACED).rename(binary)
        record = (lane / "out/run/build-broker/owner-artifacts-v2" / ("a" * 64)
                  / ("1." + "c" * 64) / "prebuilt-xtask-materialization-v2.json")
        st = os.lstat(binary)
        self.xtask_write(record, {"local_binary": {"path": str(placed), "device": st.st_dev, "inode": st.st_ino}})
        self.xtask_write(lane / pointer_path, {
            "schema": LIFECYCLE.XTASK_POINTER_SCHEMA, "key": key, "store_root": str(store),
            "materialization": {"path": str(record),
                                "sha256": "sha256:" + hashlib.sha256(record.read_bytes()).hexdigest()},
            "publication_owner": {"lease_epoch": 1, "owner_nonce": "c" * 64},
            "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
            "direct_merge": False})
        self.xtask_write(lane / LIFECYCLE.XTASK_OPT_IN,
                         {"schema": LIFECYCLE.XTASK_OPT_IN_SCHEMA, "store_root": str(store)})
        pin = self.xtask_pin(store, key, lane)
        return lane, owner, record, pin

    def placement_plan(self, lane, owner):
        return LIFECYCLE.build_plan(self.source, dict(POLICY), workspace_root=self.lanes,
                                    kinds=["xtask_placement_retire"], task_lane=lane,
                                    task_owner=owner, cwds=set())

    def store_plan(self, store, kinds, idle=None):
        policy = dict(POLICY)
        if idle is not None:
            policy["xtask_origin_idle_days"] = idle
        return LIFECYCLE.build_plan(self.source, policy, kinds=kinds, cwds=set(),
                                    xtask_origin_store=store)

    def test_a_placement_retires_with_its_pin_without_walking_the_lane(self):
        self.lanes.mkdir(mode=0o700)
        store = self.xtask_store()
        for number, (task, controller) in enumerate((("task-place001", False),
                                                     ("task-controller", True)), 1):
            key = str(number) * 64
            self.xtask_origin(store, key)
            lane, owner, record, pin = self.placed_lane(task, store, key, release=False,
                                                        controller=controller)
            placed, pointer, other = LIFECYCLE.XTASK_PLACED, LIFECYCLE.XTASK_POINTER, None
            if controller:
                placed, pointer = LIFECYCLE.CONTROLLER_PLACED, LIFECYCLE.CONTROLLER_POINTER
                other = lane / LIFECYCLE.XTASK_PLACED
                other.write_bytes(b"independent worker")
            # Still leased: kept.
            self.assertEqual(self.placement_plan(lane, owner)["actions"], [])
            WORKSPACE.update_lease(self.lanes, lane.name, owner, "release")
            plan = self.placement_plan(lane, owner)
            (item,) = plan["actions"]
            self.assertEqual((item["kind"], item["path"], item["placement"]["key"],
                              item["placement"]["binary_path"]),
                             ("xtask_placement_retire", str(lane), key, str(placed)))
            self.assertIsNotNone(item["placement"]["pin_sha256"])
            result = self.apply(plan, ["xtask_placement_retire"], name="placement-" + task)
            self.assertEqual((result["applied"], result["kept"]), (1, 0))
            done = self.journal_records("placement-" + task)[1][-1]
            self.assertEqual((done["binary_removed"], done["pointer_removed"], done["pin_released"]),
                             (True, True, True))
            self.assertFalse((lane / placed).exists() or (lane / pointer).exists() or pin.exists())
            self.assertTrue(record.exists(), "the sealed record stays as owner history")
            self.assertTrue((lane / "docs/plan.md").exists(), "the lane itself is not removed")
            self.assertTrue((store / key / "origin.json").exists())
            if other is not None:
                self.assertEqual(other.read_bytes(), b"independent worker")
            # Nothing placed any more: a new plan keeps the lane with the reason.
            self.assertEqual(self.placement_plan(lane, owner)["keeps"][0]["reason"],
                             "xtask_placement_absent")

    def test_controller_pointer_cannot_relabel_a_worker_record(self):
        self.lanes.mkdir(mode=0o700)
        store = self.xtask_store()
        key = "3" * 64
        self.xtask_origin(store, key)
        lane, owner, record, pin = self.placed_lane("task-tool-swap", store, key)
        (lane / LIFECYCLE.CONTROLLER_POINTER).parent.mkdir(parents=True, exist_ok=True)
        (lane / LIFECYCLE.XTASK_POINTER).rename(lane / LIFECYCLE.CONTROLLER_POINTER)
        plan = self.placement_plan(lane, owner)
        self.assertEqual(plan["actions"], [])
        self.assertEqual(plan["keeps"][0]["reason"], "xtask_placement_record_invalid")
        self.assertTrue(pin.exists())
        self.assertTrue((lane / LIFECYCLE.XTASK_PLACED).exists())

    def test_only_unpinned_idle_origins_are_collected(self):
        self.lanes.mkdir(mode=0o700)
        store = self.xtask_store()
        live, stale, recent = "3" * 64, "4" * 64, "5" * 64
        for key in (live, stale, recent):
            self.xtask_origin(store, key)
        consumer = self.root / "consumer-checkout"
        consumer.mkdir()
        self.xtask_pin(store, live, consumer)
        gone = self.root / "gone-checkout"
        gone.mkdir()
        stale_pin = self.xtask_pin(store, stale, gone)
        gone.rmdir()
        for key in (live, stale):
            age(store / key, 10)
            os.utime(store / "pins" / key, (time.time() - 10 * DAY,) * 2)
        with self.assertRaises(LIFECYCLE.LifecycleError):
            self.store_plan(store, ["xtask_origin_collect"])  # no idle days
        with self.assertRaises(LIFECYCLE.LifecycleError):
            self.store_plan(store, ["xtask_origin_collect", "task_lane_retire"], idle=7)
        plan = self.store_plan(store, ["xtask_origin_collect"], idle=7)
        (item,) = plan["actions"]
        self.assertEqual((item["kind"], item["key"]), ("xtask_origin_collect", stale))
        self.assertEqual([pin["name"] for pin in item["stale_pins"]], [stale_pin.name])
        reasons = {Path(keep["path"]).name: keep["reason"] for keep in plan["keeps"]}
        self.assertEqual(reasons, {live: "xtask_origin_pinned",
                                   recent: "xtask_origin_used_recently"})
        result = self.apply(plan, ["xtask_origin_collect"], name="apply-collect")
        self.assertEqual((result["applied"], result["kept"]), (1, 0))
        self.assertFalse((store / stale).exists())
        self.assertFalse((store / "pins" / stale).exists())
        self.assertTrue((store / live / "origin.json").exists())
        self.assertTrue((store / recent / "origin.json").exists())
        self.assertEqual([name for name in os.listdir(store) if name.startswith(".reclaim.")], [])

    def test_a_pin_added_after_the_plan_keeps_the_origin(self):
        self.lanes.mkdir(mode=0o700)
        store = self.xtask_store()
        key = "6" * 64
        self.xtask_origin(store, key)
        age(store / key, 10)
        plan = self.store_plan(store, ["xtask_origin_collect"], idle=7)
        self.assertEqual(len(plan["actions"]), 1)
        consumer = self.root / "late-consumer"
        consumer.mkdir()
        self.xtask_pin(store, key, consumer)
        result = self.apply(plan, ["xtask_origin_collect"], name="apply-late-pin")
        self.assertEqual((result["applied"], result["kept"]), (0, 1))
        self.assertTrue((store / key / "origin.json").exists())

    def test_staging_of_a_fenced_claim_is_collected_and_the_current_one_kept(self):
        self.lanes.mkdir(mode=0o700)
        store = self.xtask_store()
        key = "7" * 64
        self.xtask_write(store / "claims" / (key + ".json"), {
            "schema": LIFECYCLE.XTASK_CLAIM_SCHEMA, "key": key, "generation": 3,
            "nonce": "e" * 64})
        fenced = store / (".staging.%s.2.%s" % (key, "a" * 64))
        current = store / (".staging.%s.3.%s" % (key, "b" * 64))
        interrupted = store / (".reclaim.%s.%s" % (key, "c" * 32))
        for directory in (fenced, current, interrupted):
            directory.mkdir(mode=0o700)
            (directory / "xtask").write_bytes(b"x" * 4096)
        plan = self.store_plan(store, ["xtask_staging_collect"])
        self.assertEqual({Path(item["path"]).name for item in plan["actions"]},
                         {fenced.name, interrupted.name})
        self.assertEqual([keep["reason"] for keep in plan["keeps"]],
                         ["xtask_staging_of_current_claim"])
        result = self.apply(plan, ["xtask_staging_collect"], name="apply-staging")
        self.assertEqual((result["applied"], result["kept"]), (2, 0))
        self.assertFalse(fenced.exists())
        self.assertFalse(interrupted.exists())
        self.assertTrue(current.exists())


    def test_dependency_collection_is_explicit_and_unproven_coverage_stays_held(self):
        areas = self.root / "dependency-areas"
        areas.mkdir(mode=0o700)
        self.assertIn("dependency_area_collect", LIFECYCLE.EXPLICIT_ONLY_KINDS)
        plan = LIFECYCLE.build_plan(self.source, POLICY,
            kinds={"dependency_area_collect"}, dependency_area_root=areas, cwds=[])
        self.assertEqual(plan["actions"], [])
        self.assertTrue(plan["keeps"])
        with self.assertRaises(LIFECYCLE.LifecycleError):
            LIFECYCLE.build_plan(self.source, POLICY,
                kinds={"workspace_retire"}, dependency_area_root=areas, cwds=[])
        # An index that says of itself that it is complete enables nothing.
        backend, api = LIFECYCLE.dependency_area_backend()
        identity = backend._identity(areas, api)
        (areas / backend.INDEX).write_text(json.dumps({
            "schema": backend.SCHEMA, "root": identity, "revision": 1,
            "capture_complete": True, "covered_stores": [],
            "capture_fence_sha256": "a" * 64, "consumers": {},
        }))
        actions, keeps = backend.plan(self.source, areas, set(), api)
        self.assertEqual(actions, [])
        self.assertEqual(keeps[0]["reason"], "dependency_consumer_capture_incomplete")

    # Synthetic pin/index fixtures exercise storage effects only; issuing a
    # production pin additionally requires the runtime's strict history reader.
    def reuse_lane(self):
        lane, owner = self.task_lane("task-eeee1111")
        policy = lane / "xtask/support/broker-policy.v1.json"
        policy.parent.mkdir(parents=True)
        policy.write_text('{"fixture":true}\n')
        WORKSPACE.git(lane, "add", "docs/plan.md", "xtask/support/broker-policy.v1.json")
        tree = WORKSPACE.git(lane, "write-tree").strip()
        backend, api = LIFECYCLE.reuse_retention_backend()
        store = self.root / "pin-store"
        task = "task-eeee1111"
        (store / ".maintenance").mkdir(parents=True)
        (store / task).mkdir()
        raw = json.dumps({"schema":"kagiroi.autogenesis.gate_reuse_original.v1",
                          "binding":{"source_generation":"sha256:" + "a" * 64}}).encode()
        (store / task / "original.json").write_bytes(raw)
        ref = {"store_identity_sha256":"sha256:" + "b" * 64, "task_id":task,
               "record":{"name":"original.json","sha256":hashlib.sha256(raw).hexdigest(),"bytes":len(raw)}}
        ledger = self.reuse_primary(store, task, None)
        LIFECYCLE.write_json(store / ".maintenance/storage-ledger.v1.json", ledger)
        nodes = []
        for path in [policy, lane / "out/reactor/cycle/record.json"]:
            st = path.stat()
            nodes.append({"relative_path":str(path.relative_to(lane)),"kind":"file","device":st.st_dev,
                "inode":st.st_ino,"mode":st.st_mode & 0o7777,"logical_bytes":st.st_size,
                "allocated_bytes":st.st_blocks * 512,"sha256":hashlib.sha256(path.read_bytes()).hexdigest()})
        key = ref["record"]["sha256"]
        pin = {"store":backend.identity(store, api),"owner":{"task_id":task,"generation":1,"owner_nonce":"nonce","ledger_revision":1},
            "original":ref,"cycle":{"workspace":str(lane),"source_generation":"sha256:" + "a" * 64,
                "candidate_tree":tree,"object_format":"sha1"},"required_nodes":nodes,
            "source_commit":WORKSPACE.git(lane, "rev-parse", "HEAD"),
            "allocated_file_bytes":sum(n["allocated_bytes"] for n in nodes)}
        index = {"schema":backend.SCHEMA,"lane":backend.identity(lane, api),"revision":1,
                 "originals":{key:pin},"consumers":{},"proof_deletion_permitted":False}
        LIFECYCLE.write_json(lane / backend.INDEX, index)
        (lane / backend.LOCK).touch(mode=0o600)
        evidence = self.task_evidence(task, lane)
        return lane, owner, evidence, backend, api, index, store

    def reuse_plan(self, lane, owner, evidence):
        return LIFECYCLE.build_plan(self.source, dict(POLICY), workspace_root=self.lanes,
            kinds=["task_lane_payload_retire"], task_lane=lane, task_owner=owner,
            task_evidence=[evidence], cwds=set())

    def reuse_primary(self, store, task, references):
        live = {"task_id":task,"generation":1,"owner_pid":os.getpid(),"owner_nonce":"nonce",
            "phase":"active","created_unix_ms":1,"boot_session":None,"expires_unix_ms":9999999999999,
            "shares":[{"roots":[str(store)],"volume_path":str(store),"device_when_reserved":store.stat().st_dev,
                       "reserved_bytes":65536,"extended_bytes":0}],"resources":[],"references":references,"hold":None}
        ended = {"task_id":task,"generation":1,"reason":"run_ended","at_unix_ms":1,
                 "reserved_bytes":65536,"last_owned_bytes":0,"last_measure":"complete"}
        return {"schema":"kagiroi.task.storage_ledger.v1","revision":2,
                "reservations":[] if references is None else [live],
                "released":[ended] if references is None else []}

    def test_reuse_payload_retirement_preserves_original_proof_and_root_identity(self):
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        identity = backend.identity(lane, api)
        before = (lane / "out/reactor/cycle/record.json").read_bytes()
        view = backend.snapshot(lane, api)
        self.assertEqual(view, json.loads(json.dumps(view)))
        old = self.task_plan(lane, owner, [evidence])
        self.assertEqual(old["actions"], [])
        self.assertIn("gate_reuse_evidence_pinned", str(old["keeps"]))
        plan = self.reuse_plan(lane, owner, evidence)
        self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
        result = self.apply(plan, ["task_lane_payload_retire"], "reuse-payload")
        self.assertEqual(result["applied"], 1, (result,
            (self.source / "out/run/storage-lifecycle/reuse-payload/journal.jsonl").read_text()))
        self.assertEqual(backend.identity(lane, api), identity)
        self.assertEqual((lane / "out/reactor/cycle/record.json").read_bytes(), before)
        self.assertTrue((lane / "xtask/support/broker-policy.v1.json").exists())
        self.assertFalse((lane / "out/cargo").exists())
        self.assertFalse((lane / "docs").exists())
        self.assertFalse((lane / ".git/objects").exists())
        self.assertTrue((lane / WORKSPACE.MANIFEST).exists())
        self.assertEqual(self.reuse_plan(lane, owner, evidence)["actions"], [])

    def test_reuse_pin_changed_after_plan_keeps_every_payload(self):
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        plan = self.reuse_plan(lane, owner, evidence)
        self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
        index["revision"] += 1
        (lane / backend.INDEX).write_text(json.dumps(index))
        result = self.apply(plan, ["task_lane_payload_retire"], "reuse-pin-race")
        self.assertEqual(result["applied"], 0)
        self.assertTrue((lane / "out/cargo/debug/xtask").exists())
        self.assertTrue((lane / "docs/plan.md").exists())

    def test_reuse_payload_is_kept_for_any_unproven_owner_source_or_proof(self):
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        ledger_path = store / ".maintenance/storage-ledger.v1.json"
        proof, source = lane / "out/reactor/cycle/record.json", lane / "docs/plan.md"
        whole = {path: path.read_bytes() for path in
                 (ledger_path, proof, source, lane / backend.INDEX)}

        commit = WORKSPACE.git(lane, "rev-parse", "HEAD").strip()

        def ledger(change):
            value = json.loads(whole[ledger_path])
            change(value)
            ledger_path.write_text(json.dumps(value))

        def new_owner(value):
            # A new primary owner whose reservation names the lane.
            current = self.reuse_primary(store, "new-owner", [])["reservations"][0]
            current["resources"] = [{"kind": "task_lane", "path": str(lane),
                "identity": [index["lane"]["device"], index["lane"]["inode"]],
                "grown": {"measure": "complete", "owned_bytes": 0, "allocated_bytes": 1, "logical_bytes": 1,
                          "entries": 1, "clone_aware": False, "at_unix_ms": 1}}]
            value["reservations"].append(current)

        def private_commit():
            # Committing the already staged candidate leaves the tree unchanged;
            # the unrecorded commit itself must still prevent the retirement.
            WORKSPACE.git(lane, "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
                          "commit", "--quiet", "-m", "private candidate commit")
            self.assertEqual(WORKSPACE.git(lane, "write-tree"),
                             next(iter(index["originals"].values()))["cycle"]["candidate_tree"])

        (key, pin), = index["originals"].items()
        pending = dict(index, consumers={"pending": {
            "store": pin["store"], "owner": pin["owner"], "original": pin["original"],
            "original_key": key, "registration": "pending"}})
        for name, change, reason in (
                ("unknown owner", lambda: ledger(lambda value: value["released"][0].update(
                    reason="superseded_by_new_attempt")), ""),
                ("new primary owner", lambda: ledger(new_owner), "payload_owned_by_current_dispatch"),
                ("no ledger", ledger_path.unlink, ""),
                ("pending consumer", lambda: (lane / backend.INDEX).write_text(json.dumps(pending)),
                 "consumer_pending_or_unknown"),
                ("tampered proof", lambda: proof.write_text('{"tampered":true}'), ""),
                ("private commit", private_commit, "unrecorded_commit_keep"),
                ("unsaved change", lambda: source.write_text("new unsaved change\n"), "")):
            with self.subTest(name=name):
                ready = self.reuse_plan(lane, owner, evidence)
                self.assertEqual(len(ready["actions"]), 1, ready["keeps"])
                change()
                plan = self.reuse_plan(lane, owner, evidence)
                self.assertEqual(plan["actions"], [])
                self.assertIn(reason, str(plan["keeps"]))
                for path, data in whole.items():
                    if path != source:  # The last change; Git would see a new mtime.
                        path.write_bytes(data)
                WORKSPACE.git(lane, "update-ref", "HEAD", commit)

    def test_reuse_two_consumer_stores_keep_proof_after_one_dispatch_ends(self):
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        key = next(iter(index["originals"]))
        for i in range(2):
            consumer = self.root / ("consumer-store-" + str(i))
            (consumer / ".maintenance").mkdir(parents=True)
            task = "consumer-" + str(i)
            ref = {"kind":"gate_reuse_evidence","path":str(lane),"key":key,
                   "identity":[index["lane"]["device"],index["lane"]["inode"]],
                   "allocated_bytes":0,"built":False,"at_unix_ms":1}
            LIFECYCLE.write_json(consumer / ".maintenance/storage-ledger.v1.json",
                                self.reuse_primary(consumer, task, [ref] if i else None))
            index["consumers"][task] = {"store":backend.identity(consumer,api),
                "owner":{"task_id":task,"generation":1,"owner_nonce":"nonce","ledger_revision":1},
                "original_key":key,"original":index["originals"][key]["original"],"registration":"recorded"}
        (lane / backend.INDEX).write_text(json.dumps(index))
        plan = self.reuse_plan(lane, owner, evidence)
        self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
        result = self.apply(plan,["task_lane_payload_retire"],"reuse-two-stores")
        self.assertEqual(result["applied"], 1, result)
        self.assertTrue((lane / "out/reactor/cycle/record.json").exists())
        self.assertFalse(json.loads((lane / backend.INDEX).read_text())["proof_deletion_permitted"])

    # #160 E11a review 12 (DESIGN.md §22): the payload kind with the real
    # helper. Its plan lists the payload with the whole plan budget (no
    # share), and its apply removes exactly that whole list or nothing.
    def reuse_bulk(self, lane, count):
        bulk = lane / "out/cargo/debug/bulk"
        bulk.mkdir(parents=True)
        for i in range(count):
            (bulk / ("f%04d" % i)).write_bytes(b"x")
        return bulk

    def test_reuse_payload_partly_removed_is_kept_and_never_planned_again(self):
        # §22.2: an apply stopped after it removed some of the payload is
        # kept with a possible partial effect, and no plan of the payload
        # kind is made afterwards (the source state no longer holds).
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        self.reuse_bulk(lane, 50)
        plan = self.reuse_plan(lane, owner, evidence)
        self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
        real = LIFECYCLE.remove_task_lane
        calls = []

        def stopped(*args, **kwargs):
            calls.append(args[0])
            if len(calls) == 2:
                raise LIFECYCLE.MaintenanceDeadline("maintenance_deadline_reached")
            return real(*args, **kwargs)

        with mock.patch.object(LIFECYCLE, "remove_task_lane", stopped):
            result = self.apply(plan, ["task_lane_payload_retire"], "reuse-partial")
        self.assertEqual((result["applied"], result["kept"]), (0, 1), result)
        self.assertTrue(result["partial_effect_possible"], result)
        self.assertTrue(backend.payload_paths(lane))
        self.assertTrue((lane / "out/reactor/cycle/record.json").exists())
        again = self.reuse_plan(lane, owner, evidence)
        self.assertEqual(again["actions"], [])
        # §23.5 (L1): the index the apply removed first no longer matches
        # the candidate tree the pin recorded.
        self.assertEqual([keep["reason"] for keep in again["keeps"]],
                         ["reuse_retention_keep:reuse_retention_candidate_tree_changed"])
        refused = self.apply(plan, ["task_lane_payload_retire"], "reuse-partial-again")
        self.assertEqual(refused["applied"], 0, refused)

    def test_apply_journal_and_its_directories_are_flushed_to_the_drive(self):
        # §32.1: every journal line of an apply (the intent of each action
        # and each record it notes, `tail_intent` among them) is made
        # durable with F_FULLFSYNC on macOS (the drive's cache flushed), and
        # so are the new artifact directory and its parent.
        profile = self.source / "out/cargo/debug"
        self.cargo_unit(profile, "xtask", "a" * 16, 30)
        self.cargo_unit(profile, "xtask", "b" * 16, 1)
        plan = self.plan(kinds=["cargo_stale_variant"])
        destination = self.source / "out/run/storage-lifecycle/full-sync"
        synced = []
        real = fcntl.fcntl

        def recording(descriptor, command, *args):
            if command == getattr(fcntl, "F_FULLFSYNC", None):
                synced.append(os.fstat(descriptor))
            return real(descriptor, command, *args)

        with mock.patch.object(LIFECYCLE.fcntl, "fcntl", recording), \
                mock.patch.object(LIFECYCLE, "full_fsync", DRIVE_FSYNC):
            result = self.apply(plan, ["cargo_stale_variant"], "full-sync")
        self.assertEqual(result["applied"], 1, result)
        if not hasattr(fcntl, "F_FULLFSYNC"):
            self.skipTest("F_FULLFSYNC is macOS only")
        identities = {(st.st_dev, st.st_ino) for st in synced}
        for path in [destination / "journal.jsonl", destination, destination.parent]:
            st = os.stat(path)
            self.assertIn((st.st_dev, st.st_ino), identities, path)
        journal = (destination / "journal.jsonl").read_text().splitlines()
        journal_st = os.stat(destination / "journal.jsonl")
        flushes = sum(1 for st in synced if (st.st_dev, st.st_ino) == (journal_st.st_dev, journal_st.st_ino))
        self.assertGreaterEqual(flushes, len(journal), journal)

    def test_plan_deadline_stop_has_the_same_record_and_a_fresh_plan_progresses(self):
        # #195 C3: a plan that reaches its own --max-seconds inside the payload
        # inventory leaves the same non-destructive record as a budget stop,
        # marked deadline_reached, and a fresh plan then retires the lane.
        import io
        from contextlib import redirect_stdout
        lane, owner, evidence, backend, api, index, store = self.reuse_lane()
        whole, whole_owner = self.task_lane("task-ffff2222")
        whole_evidence = self.task_evidence("task-ffff2222", whole)
        for target in (lane, whole):
            extra = target / "out/cargo/debug/many"
            extra.mkdir()
            for i in range(30):
                (extra / ("f%03d" % i)).write_bytes(b"x")
        identity = backend.identity(lane, api)
        record = (lane / "out/reactor/cycle/record.json").read_bytes()
        inventory = LIFECYCLE.lane_inventory
        stops, expire = [], []

        def observed_inventory(path, *args, **kwargs):
            # The signature stays generic: the whole-lane kind lists with its
            # share of the budget (#160 E11a), the payload kind with all of it
            # (DESIGN.md §22.1).
            if str(path) in expire:
                # The child's own deadline passes while it walks this tree.
                LIFECYCLE.MAINTENANCE_DEADLINE.set(LIFECYCLE.time.monotonic() - 1)
            try:
                return inventory(path, *args, **kwargs)
            except LIFECYCLE.MaintenanceDeadline as error:
                stops.append((str(path), type(error).__name__))
                raise

        def run(kind, target, target_owner, target_evidence, name):
            output = self.source / "out/run" / name
            argv = ["plan", "--source", str(self.source), "--workspace-root", str(self.lanes),
                    "--kind", kind, "--task-lane", str(target), "--task-owner", target_owner,
                    "--task-evidence", str(target_evidence), "--artifact-dir", str(output),
                    "--hot-days", "0", "--hot-sessions", "0", "--cargo-stale-days", "0",
                    "--workspace-idle-days", "0", "--max-hash-bytes", str(16 << 20),
                    "--max-directory-entries", "10000", "--max-seconds", "60"]
            with mock.patch.object(LIFECYCLE, "process_cwds", return_value=set()), \
                    mock.patch.object(LIFECYCLE, "lane_inventory", observed_inventory), \
                    redirect_stdout(io.StringIO()):
                return LIFECYCLE.main(argv), output

        for kind, target, target_owner, target_evidence in (
                ("task_lane_payload_retire", lane, owner, evidence),
                ("task_lane_retire", whole, whole_owner, whole_evidence)):
            with self.subTest(kind=kind):
                stopped_tree = target / "out/cargo" if kind == "task_lane_payload_retire" else target
                code, ample = run(kind, target, target_owner, target_evidence,
                                  "ample-" + kind)
                self.assertEqual(code, 0)
                plan = json.loads((ample / "plan.json").read_text())
                self.assertEqual(len(plan["actions"]), 1, plan["keeps"])
                del stops[:]
                expire[:] = [str(stopped_tree)]
                code, stopped = run(kind, target, target_owner, target_evidence,
                                    "stopped-" + kind)
                expire[:] = []
                self.assertEqual(code, 78)
                self.assertEqual(stops[-1:], [(str(stopped_tree), "MaintenanceDeadline")])
                self.assertFalse((stopped / "plan.json").exists())
                result = json.loads((stopped / "result.json").read_text())
                self.assertEqual(result["kinds"], [kind])
                self.assertEqual((result["selected"], result["applied"], result["kept"]), (0, 0, 0))
                self.assertEqual((result["budget_exhausted"], result["deadline_reached"],
                                  result["partial_effect_possible"]),
                                 (False, True, False))
                self.assertEqual(result["blocking_reason"], "maintenance_deadline_reached")
                usage = result["maintenance_budget"]
                self.assertEqual((usage["max_hash_bytes"], usage["max_seconds"]), (16 << 20, 60))
                self.assertLessEqual(usage["directory_entries"], usage["max_directory_entries"])
                self.assertIsNone(result["plan_sha256"])
                journal = [json.loads(line) for line in (stopped / "journal.jsonl").read_text().splitlines()]
                self.assertEqual(journal, [{"schema": LIFECYCLE.JOURNAL_SCHEMA, "phase": "blocked",
                                            "reason": result["blocking_reason"]}])
                self.assertTrue((target / "out/cargo/debug/many/f029").exists())
                code, fresh = run(kind, target, target_owner, target_evidence,
                                  "fresh-" + kind)
                self.assertEqual(code, 0)
                applied = self.apply(json.loads((fresh / "plan.json").read_text()), [kind],
                                     name="retry-" + kind)
                self.assertEqual((applied["applied"], applied["kept"]), (1, 0), applied)
        self.assertEqual(backend.identity(lane, api), identity)
        self.assertEqual((lane / "out/reactor/cycle/record.json").read_bytes(), record)
        self.assertFalse((lane / "out/cargo").exists())
        self.assertFalse(whole.exists())

    def test_git_timeout_is_a_deadline_stop_not_a_keep_reason(self):
        # #195 C3: git expiring at the plan's deadline is the same stop as
        # ps/lsof, never an uncaught crash or an answer about a commit/list.
        with mock.patch.object(subprocess, "run",
                               side_effect=subprocess.TimeoutExpired(["git"], 1)):
            with self.assertRaisesRegex(LIFECYCLE.MaintenanceDeadline, "maintenance_deadline_reached"):
                LIFECYCLE.git_output(self.source, "rev-parse", "HEAD")
            with self.assertRaises(LIFECYCLE.MaintenanceDeadline):
                LIFECYCLE.contained_in_source(self.source, "0" * 40)
            with self.assertRaises(LIFECYCLE.MaintenanceDeadline):
                LIFECYCLE.linked_worktrees(self.source)


RELEASE_SCRIPT = Path(__file__).resolve().parents[1] / "kagiroi_task_lane_release.py"
RELEASE_SPEC = importlib.util.spec_from_file_location("task_lane_release", RELEASE_SCRIPT)
RELEASE = importlib.util.module_from_spec(RELEASE_SPEC)
RELEASE_SPEC.loader.exec_module(RELEASE)


class TaskLaneTailRootTests(unittest.TestCase):
    """#160 E11a §32.4 (PR #258 review P1-2 and durability): only the lane
    root's own removal, durable in its parent directory, is recorded as it."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="kagiroi-tail-root-test-")
        self.root = Path(self.temporary.name).resolve()

    def tearDown(self):
        self.temporary.cleanup()

    def skeleton(self, name):
        lane = self.root / name
        (lane / ".git").mkdir(parents=True)
        (lane / ".git/HEAD").write_text("ref")
        entries = []
        for path in (".git/HEAD", ".git", ""):
            item = os.lstat(lane / path) if path else os.lstat(lane)
            entries.append({"path": path, "type": "file" if path == ".git/HEAD" else "directory",
                            "dev": item.st_dev, "ino": item.st_ino, "blocks": item.st_blocks})
        # §32.5 (P1-A): the root's tombstone, as `task_lane_tail` records it.
        entries[-1]["tombstone"] = ".%s.retire-%s" % (name, "0" * 32)
        return lane, entries

    def test_a_root_renamed_away_before_its_stat_is_not_recorded_removed(self):
        """P1-2: `.git` removed and recorded, then the lane renamed away from
        outside right before the root's stat: the root is not recorded (no
        `tail_step` of `path: ""` at all, absent or not), the tail stops
        unconfirmed, and nothing of the renamed directory is touched."""
        lane, entries = self.skeleton("renamed")
        moved = self.root / "moved-away"
        real = LIFECYCLE.open_lane_path

        def rename_before_root(path, relative, recorded):
            if not relative:
                os.rename(lane, moved)
            return real(path, relative, recorded)
        records = []
        with mock.patch.object(LIFECYCLE, "open_lane_path", side_effect=rename_before_root):
            with self.assertRaises(LIFECYCLE.PartialDeletion) as raised:
                LIFECYCLE.remove_skeleton(lane, entries, note=records.append)
        self.assertEqual(str(raised.exception.cause), "task_lane_tail_root_absent_unconfirmed")
        self.assertEqual([record["path"] for record in records], [".git/HEAD", ".git"])
        self.assertTrue(moved.is_dir())

    def test_a_failed_sync_of_the_roots_parent_records_no_root_removal(self):
        """Durability: the root's removal is recorded only after its parent
        directory is synced; a failed sync raises before any record of it."""
        lane, entries = self.skeleton("unsynced")
        records = []
        parent = os.lstat(self.root)
        real = LIFECYCLE.full_fsync

        def fail_on_parent(descriptor):
            current = os.fstat(descriptor)
            if (current.st_dev, current.st_ino) == (parent.st_dev, parent.st_ino):
                raise OSError(errno.EIO, "injected sync failure")
            return real(descriptor)
        with mock.patch.object(LIFECYCLE, "full_fsync", side_effect=fail_on_parent) as synced:
            with self.assertRaises(LIFECYCLE.PartialDeletion):
                LIFECYCLE.remove_skeleton(lane, entries, note=records.append)
        self.assertEqual([record["path"] for record in records], [".git/HEAD", ".git"])
        self.assertEqual(synced.call_count, 1)
        # The sync comes after the removal itself.
        self.assertEqual(list(self.root.iterdir()), [])

    # --- §32.5 (PR #258 re-review P1-A): the root through its tombstone ---

    def assert_root_not_recorded(self, records, lane_entries):
        self.assertEqual([record["path"] for record in records], [".git/HEAD", ".git"])
        self.assertFalse(any(record.get("tombstone") for record in records))

    def identity(self, path):
        item = os.lstat(path)
        return item.st_dev, item.st_ino

    def replace_before_rmdir(self, parent, lane, recorded, moved, swapped):
        """`os.rmdir` that, right before the root's removal (under the
        lane's name or a tombstone of it, as the recorded directory), renames
        it away and makes another directory under that name (the window
        between any check and a removal by name)."""
        real = os.rmdir

        def rmdir(name, *args, **kwargs):
            text = os.fsdecode(name)
            if (not swapped and kwargs.get("dir_fd") is not None
                    and (text == lane.name or text.startswith(".%s.retire-" % lane.name))):
                current = os.stat(name, dir_fd=kwargs["dir_fd"], follow_symlinks=False)
                if (current.st_dev, current.st_ino) == recorded:
                    swapped.append(text)
                    os.rename(parent / text, moved)
                    (parent / text).mkdir()
            return real(name, *args, **kwargs)
        return rmdir

    def test_a_root_whose_tombstone_name_is_taken_is_kept_where_it_is(self):
        """P1-A: a directory already under the tombstone's name is never
        replaced (no-replace rename): the root stays under the lane's name,
        the other directory as it was, and nothing of the root is recorded."""
        lane, entries = self.skeleton("taken")
        tombstone = self.root / entries[-1]["tombstone"]
        tombstone.mkdir()
        (tombstone / "theirs").write_text("x")
        records = []
        with self.assertRaises(LIFECYCLE.PartialDeletion) as raised:
            LIFECYCLE.remove_skeleton(lane, entries, note=records.append)
        expected = ("task_lane_tail_tombstone_exists" if sys.platform == "darwin"
                    else "task_lane_tail_root_unlink_unverifiable_platform")
        self.assertEqual(str(raised.exception.cause), expected)
        self.assert_root_not_recorded(records, entries)
        self.assertEqual(self.identity(lane), (entries[-1]["dev"], entries[-1]["ino"]))
        self.assertEqual((tombstone / "theirs").read_text(), "x")

    @unittest.skipUnless(sys.platform == "darwin", "measured on macOS APFS only")
    def test_another_directory_under_the_tombstone_is_put_back_not_removed(self):
        """P1-A (d): renamed, then another directory found under the
        tombstone (`task_lane_tail_root_identity_mismatch`): it is put back
        under the lane's name and nothing is removed or recorded; when the
        lane's name is taken meanwhile, the tombstone is kept and named."""
        for taken in (False, True):
            with self.subTest(taken=taken):
                lane, entries = self.skeleton("mismatch-%d" % taken)
                recorded = (entries[-1]["dev"], entries[-1]["ino"])
                tombstone = self.root / entries[-1]["tombstone"]
                moved = self.root / ("moved-%d" % taken)
                real = LIFECYCLE.rename_noreplace

                def swap_after_rename(directory, source, destination):
                    real(directory, source, destination)
                    if os.fsdecode(destination) == tombstone.name:
                        os.rename(tombstone, moved)
                        tombstone.mkdir()
                        if taken:
                            lane.mkdir()
                records = []
                with mock.patch.object(LIFECYCLE, "rename_noreplace",
                                       side_effect=swap_after_rename):
                    with self.assertRaises(LIFECYCLE.PartialDeletion) as raised:
                        LIFECYCLE.remove_skeleton(lane, entries, note=records.append)
                self.assert_root_not_recorded(records, entries)
                self.assertEqual(self.identity(moved), recorded)
                if taken:
                    self.assertEqual(str(raised.exception.cause),
                                     "task_lane_tail_tombstone_kept:" + tombstone.name)
                    self.assertTrue(tombstone.is_dir())
                else:
                    self.assertEqual(str(raised.exception.cause),
                                     "task_lane_tail_root_identity_mismatch")
                    self.assertFalse(tombstone.exists())
                    self.assertTrue(lane.is_dir())

    def test_a_root_is_not_removed_where_its_removal_cannot_be_confirmed(self):
        """P1-A: where no removal of a directory can be confirmed on its
        descriptor (not measured: any platform but macOS), the root is not
        renamed or removed at all."""
        lane, entries = self.skeleton("unmeasured")
        records = []
        with mock.patch.object(LIFECYCLE.sys, "platform", "linux"):
            with self.assertRaises(LIFECYCLE.PartialDeletion) as raised:
                LIFECYCLE.remove_skeleton(lane, entries, note=records.append)
        self.assertEqual(str(raised.exception.cause),
                         "task_lane_tail_root_unlink_unverifiable_platform")
        self.assert_root_not_recorded(records, entries)
        self.assertEqual(self.identity(lane), (entries[-1]["dev"], entries[-1]["ino"]))


class TaskLaneReleaseWriteTests(unittest.TestCase):
    """#160 E11a §32.4 (PR #258 review P2-2): an operator's release line is
    written whole or not reported requested."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="kagiroi-lane-release-test-")
        self.task = Path(self.temporary.name).resolve()
        (self.task / RELEASE.INTENT).write_text(json.dumps(
            {"attempt": "1-2-3", "policy": {"stalled_attempt_cap": 3}}))
        (self.task / RELEASE.SIDECAR).write_text(json.dumps(
            {"attempt": "1-2-3", "status": "kept", "retry": "operator", "reason": "x"}))

    def tearDown(self):
        self.temporary.cleanup()

    def short_then(self, after):
        """`os.write` that writes 7 bytes of the first call, then `after`."""
        real, calls = os.write, []

        def write(descriptor, data):
            calls.append(len(data))
            if len(calls) == 1:
                return real(descriptor, bytes(data[:7]))
            if after == "rest":
                return real(descriptor, data)
            raise OSError(errno.ENOSPC, "No space left on device")
        return write, calls

    def test_a_short_write_is_finished_before_the_release_is_requested(self):
        write, calls = self.short_then("rest")
        with mock.patch.object(RELEASE.os, "write", side_effect=write):
            result = RELEASE.release(self.task, "checked by hand")
        self.assertEqual(result["status"], "requested")
        self.assertEqual(len(calls), 2)
        data = (self.task / RELEASE.CHAIN).read_bytes()
        self.assertTrue(data.endswith(b"\n"))
        lines, end, _ = RELEASE.chain_lines(self.task)
        self.assertEqual((len(lines), end), (1, len(data)))
        self.assertEqual(lines[0]["kind"], "operator_release")

    def test_a_short_write_then_enospc_is_no_release(self):
        write, calls = self.short_then("enospc")
        with mock.patch.object(RELEASE.os, "write", side_effect=write), \
                mock.patch("sys.stdout"):
            code = RELEASE.main(["release", "--task-dir", str(self.task),
                                 "--reason", "checked by hand"])
        self.assertEqual(code, 78)
        self.assertEqual(len(calls), 2)
        self.assertEqual((self.task / RELEASE.CHAIN).read_bytes(), b"")
        self.assertEqual(RELEASE.chain_lines(self.task)[0], [])
        with self.assertRaises(OSError):
            with mock.patch.object(RELEASE.os, "write", side_effect=self.short_then("enospc")[0]):
                RELEASE.release(self.task, "checked by hand")
        with self.assertRaises(OSError):  # A write that makes no progress is a failure too.
            with mock.patch.object(RELEASE.os, "write", return_value=0):
                RELEASE.release(self.task, "checked by hand")
        self.assertEqual(RELEASE.chain_lines(self.task)[0], [])

    def test_an_invalidated_completion_is_released_as_a_hold(self):
        """#160 E11a §32.5 (P2-B): a completion the runtime invalidated for
        re-verification (the original kept, `retry: operator`) is released
        like any hold, the line naming the original it invalidated."""
        original = {"name": "lane-sweep-1-2-3-invalidated-completion.json",
                    "sha256": "0" * 64, "bytes": 2}
        (self.task / RELEASE.SIDECAR).write_text(json.dumps(
            {"attempt": "1-2-3", "status": "kept", "retry": "operator", "by": "invalidation",
             "reason": "maintenance_completion_invalidated:lane_present",
             "invalidated_completion": original, "invalidated_status": "retired"}))
        result = RELEASE.release(self.task, "lane back at its path; checked by hand")
        self.assertEqual(result["status"], "requested")
        lines, _, _ = RELEASE.chain_lines(self.task)
        self.assertEqual(lines[-1]["released_hold"]["invalidated_completion"], original)
        self.assertEqual(lines[-1]["released_hold"]["invalidated_status"], "retired")
        self.assertEqual(lines[-1]["released_hold"]["retry"], "operator")


if __name__ == "__main__":
    unittest.main()
