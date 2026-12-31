"""Check the developer entry points using disposable files and process arguments."""
import contextlib
import fcntl
import io
import json
import os
import re
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_dawn_record as recorder
import kagiroi_dev_cycle as cycle
import kagiroi_guest_slot as slot
import kagiroi_lane_status as lanes
import kagiroi_workbench as workbench


class DevelopmentCommands(unittest.TestCase):
    def setUp(self):
        # The store on the desktop's disk has its own tests (test_kagiroi_update.py).
        updates = patch.object(cycle, "prepare_updates")
        self.prepare_updates = updates.start()
        self.addCleanup(updates.stop)
        # doctor names a checkout that others may write to. The checkouts made
        # here must not become one through the umask of the terminal.
        self.addCleanup(os.umask, os.umask(0o022))

    def test_archive_and_workspace_moves_prepare_one_witness_per_profile(self):
        archive = {
            "kernel/src/compat/linux/boot_view.rs",
            "kernel/src/compat/linux/public_rootfs.rs",
            "kernel/src/storage/boot_view_runtime.rs",
            "kernel/src/storage/boot_open.rs",
            "libraryOS/linux_libos/src/image/ids.rs",
            "libraryOS/linux_libos/src/image/procself.rs",
            "libraryOS/linux_libos/src/image/sandbox.rs",
        }
        for paths in [archive, *({path} for path in sorted(archive))]:
            with self.subTest(paths=paths), patch.object(cycle, "prepare_fixed_hello") as collect:
                cycle.prepare_archive_exec("base", "gen", paths, merge_gates=True)
                collect.assert_called_once_with(
                    "base", "gen", "archive-exec", "archive-exec-probe", merge_gates=True)
        server = {"libraryOS/linux_compat/src/server/private_workspace/file.rs"}
        old = {"kernel/src/compat/linux/prelude_state.rs"}
        current = {"kernel/src/proc/resident_task.rs"}
        for paths in (old, current, old | current):
            with self.subTest(paths=paths), patch.object(cycle, "prepare_fixed_hello") as collect:
                cycle.prepare_futex_workspace("base", "gen", paths | server)
                collect.assert_called_once_with(
                    "base", "gen", "futex-workspace", "self-host-m0b-probe",
                    storage_features="self-host-workspace-mount", merge_gates=False)
        with patch.object(cycle, "prepare_fixed_hello") as collect:
            cycle.prepare_archive_exec("base", "gen", old | current)
            cycle.prepare_futex_workspace("base", "gen", old | current)
            cycle.prepare_futex_workspace("base", "gen", server)
            collect.assert_not_called()

        # Two probe paths in a diff need not be part of the same live scenario.
        args = cycle.argparse.Namespace(base="base", merge_preview="plan", merge_gates=True)
        with patch.object(cycle, "checked_head", return_value="head"), \
                patch.object(cycle, "git", return_value="a\nb") as diff, \
                patch.object(cycle, "merge_preview", return_value={"guest_preparations":[]}) as preview, \
                patch.object(cycle, "prepare_futex_workspace") as futex, \
                patch.object(cycle, "prepare_archive_exec") as archive_exec, \
                patch.object(cycle, "prepare_dawn_shared") as dawn, \
                patch.object(cycle, "prepare_linux_abi") as linux_abi:
            cycle.prepare_guests(args, "gen")
            diff.assert_not_called()
            preview.return_value = {"guest_preparations":["archive-exec"]}
            cycle.prepare_guests(args, "gen")
            diff.assert_called_once_with(cycle.ROOT, "diff", "--name-only", "--no-renames", "--end-of-options", "base", "--")
            archive_exec.assert_called_once_with("base", "gen", {"a", "b"}, merge_gates=True)
            futex.assert_not_called()
            dawn.assert_not_called()
            linux_abi.assert_not_called()
            preview.return_value = {"guest_preparations":["linux-abi"]}
            cycle.prepare_guests(args, "gen")
            linux_abi.assert_called_once_with("base", "gen", {"a", "b"})
            archive_exec.assert_called_once()
            preview.return_value = {"guest_preparations":["unknown"]}
            cycle.prepare_guests(args, "gen")
            futex.assert_called_once()
            dawn.assert_called_once()
            self.assertEqual(linux_abi.call_count, 2)

    def test_shelf_capture_requires_its_own_recipe_and_respects_the_merge_plan(self):
        args = cycle.argparse.Namespace(base="base", merge_preview="plan", merge_gates=True)
        with patch.object(cycle, "checked_head", return_value="head"), \
                patch.object(cycle, "git", return_value="apps/hello_world/src/main.rs") as diff, \
                patch.object(cycle, "merge_preview", return_value={"guest_preparations":["shelf-trial"]}) as plan, \
                patch.object(cycle, "prepare_desktop_witness") as trial:
            cycle.prepare_guests(args, "gen")
            trial.assert_not_called()
            diff.return_value = "apps/shelf/memo/bin/memo"
            cycle.prepare_guests(args, "gen")
            trial.assert_called_once_with("base", "gen", "shelf-trial", "scripts/kagiroi_shelf_trial.py",
                                          "Shelf installation and removal")
            plan.return_value = {"guest_preparations":[]}
            cycle.prepare_guests(args, "gen")
            trial.assert_called_once()

    def test_a_second_attempt_on_the_same_source_builds_its_image_again(self):
        # A later step of the first attempt replaces the image on disk. The kept
        # result of the first build must not stand for it in the second.
        stopped = subprocess.CalledProcessError(1, "build")
        with tempfile.TemporaryDirectory() as folder, patch.object(cycle, "ROOT", Path(folder)), \
                patch.object(cycle.subprocess, "run", side_effect=stopped) as run, \
                contextlib.redirect_stdout(io.StringIO()):
            for _ in range(2):
                with self.assertRaises(subprocess.CalledProcessError):
                    cycle.prepare_fixed_hello("base", "gen", "archive-exec", "archive-exec-probe")
            builds = [list(map(str, call.args[0])) for call in run.call_args_list]
            self.assertEqual(len(builds), 2)
            places = [argv[argv.index("--artifact-dir") + 1] for argv in builds]
            self.assertNotEqual(*places)
            for argv, place in zip(builds, places):
                # The broker's own option, and a place that this attempt owns.
                self.assertLess(argv.index("--artifact-dir"), argv.index("--"))
                self.assertTrue((Path(place).parent / "build.log").is_file())
                self.assertEqual(argv[-1], "build-all")

    def test_linux_conditions_are_measured_once_for_the_sources_they_run(self):
        generation = "sha256:" + "a" * 64
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp).resolve()
            area = repo / "out/review/linux-abi"
            locator = area / ("a" * 64 + ".json")
            calls = []

            def measure(command, **options):
                calls.append(command)
                work = command[6]
                self.assertEqual(command, ["python3", "-I", "-S", "-B", "apps/abi_resolver/live_witness.py",
                                           "prepare", work, "--generation", generation])
                self.assertEqual(work.parent, area)
                self.assertEqual(options["cwd"], repo)
                if self.code == 0:
                    (work / "witness.json").write_bytes(b"{}")
                return subprocess.CompletedProcess(command, self.code)

            with patch.object(cycle, "ROOT", repo), patch.object(cycle, "revision", return_value="b" * 40), \
                    patch.object(cycle, "source", return_value=generation) as current, \
                    patch.object(cycle.subprocess, "run", side_effect=measure), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.code = 0
                for paths in ({"libraryOS/linux_libos/src/image/exec.rs"}, {"libraryOS/vfs/src/lib.rs"},
                              {"libraryOS/linux_libos/src/x86_64.rs"}, {"apps/abi_resolver/evolve.py"}):
                    cycle.prepare_linux_abi("base", generation, paths)
                self.assertEqual(calls, [])
                # A failed comparison or a source that moved on publishes nothing.
                self.code = 1
                with self.assertRaisesRegex(ValueError, "Linux ARM64 conditions"):
                    cycle.prepare_linux_abi("base", generation, {"libraryOS/vfs/src/backend.rs"})
                self.code = 0
                current.return_value = "sha256:" + "c" * 64
                with self.assertRaisesRegex(ValueError, "source changed"):
                    cycle.prepare_linux_abi("base", generation, {"libraryOS/ioos/src/pkg_store.rs"})
                self.assertFalse(locator.exists())
                current.return_value = generation
                cycle.prepare_linux_abi("base", generation, {"libraryOS/linux_libos/src/image/epoll.rs"})
            self.assertEqual(len(calls), 3)
            record = json.loads(locator.read_text())
            self.assertEqual(record, {"attempt": calls[-1][6].name, "base": "b" * 40, "source": generation,
                                      "witness_sha256": cycle.hashlib.sha256(b"{}").hexdigest()})

    def test_broker_publication_identifies_the_functional_local_pass(self):
        from copy import deepcopy
        from hashlib import sha256
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp).resolve()
            root = Path("out/reactor/development-cycle-v1")
            cycle_id = "development-cycle-test"
            snapshot = root / "cycles" / cycle_id
            head, base = "e" * 40, "b" * 40
            source = "sha256:" + "a" * 64
            reason = "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF"
            phases = ("generation_preparation", "goal_current", "impact", "preflight", "gate_plan", "live", "cleanup", "review_decision")
            event = {"event":"DevelopmentCycleAccepted", "measurement_owner":"BuildFlightBrokerV1"}
            def write(path, obj):
                path = repo / path
                path.parent.mkdir(parents=True, exist_ok=True)
                data = json.dumps(obj).encode()
                path.write_bytes(data)
                return "sha256:" + sha256(data).hexdigest()

            rows = {}
            def file(name, value):
                digest = write(snapshot / name, value)
                write(root / name, value)
                rows[name] = {"path":name, "sha256":digest[7:], "size":(repo/snapshot/name).stat().st_size}
                return digest
            source_row = {"version":1}
            phase_digest = file("phase.json", source_row)
            cycle_doc = {"schema":"kagiroi.autogenesis.development_cycle.v1", "git":{"commit":head,"dirty":False},
                         "cycle_id":cycle_id, "base":base, "source_generation":source,"final_source_generation":source,
                         "functional_acceptance_eligible":True,"slo_local_acceptance_eligible":True,"verdict":"diagnostic_only",
                         "status":"done","blocking_reason":reason,"execution_lane":"local_interactive","structured_terminal_event":event,
                         "phases":[{"phase":name,"status":"passed","artifact":{"exists":True,"path":str(root/"phase.json"),"digest":phase_digest}} for name in phases]}
            for key in ("blocked","plan_only","source_generation_stale","parent_closeout_accepted","release_proof","acceptance_eligible"):
                cycle_doc[key] = False
            file("development-cycle.json",cycle_doc)
            file("development-cycle-slo.json",{})
            file("gate-plan/autogenesis-gate-plan.json",{})
            file("live/development-cycle-live-requirements.json",{})
            observation = {"cycle_id":cycle_id,"wrapper_exit_code":0,"terminal_event":event,"status":"done","verdict":"diagnostic_only",
                           "blocking_reason":reason, "slo_met":True,"acceptance_eligible":False,"release_proof":False}
            file("broker-process-exit-observation.json",observation)
            manifest_path = snapshot / "cycle-manifest.json"
            manifest_digest = write(manifest_path,{"schema":"kagiroi.autogenesis.development_cycle_snapshot.v2","cycle_id":cycle_id,
                                    "source_generation":source,"git":cycle_doc["git"],"release_proof":False,"acceptance_eligible":False,
                                    "blocking_reason":reason,"artifact_root":str(root),"file_count":len(rows),"files":list(rows.values())})
            ref = {"path":str(manifest_path),"digest":manifest_digest}
            owner=Path("out/run/build-broker/owner-artifacts-v2")/"action"/"1.nonce"
            key={"action_id":"action","lease_epoch":1,"owner_nonce":"nonce","source_generation":source[7:]}
            pub=write(owner/"publication.json",{"schema":"kagiroi.build_flight_broker.publication.v2",**key,"release_proof":False,
                      "snapshot_required":True,"snapshot_manifest_digest":manifest_digest,"snapshot_manifest_path":str(manifest_path)})
            native=owner/"native-same-posix-session-diagnostic.json"
            native_digest=write(native,{"contract":"NativeSamePosixSessionDiagnosticV1","execution_class":"authority-free-local-diagnostic",
                                       "release_proof":False,"acceptance_eligible":False})
            terminal=write(owner/"terminal.json",{"schema":"kagiroi.build_flight_broker.terminal.v2","contract":"BuildFlightBrokerTerminalV2",
                           **key,"complete":True,"role":"owner","release_proof":False,"acceptance_eligible":False,"snapshot_manifest":{"required":True,**ref},
                           "owner_artifacts":{"publication_path":str(repo/owner/"publication.json"),"publication_digest":pub},
                           "diagnostics":[{"path":str(repo/native),"digest":native_digest}],
                           "verdict":{"status":"done","exit_code":0,"acceptance_eligible":False,"blocked":False,"blocking_reason":"not_applicable"}})
            pointer={"schema":"kagiroi.build_flight_broker.development_cycle_diagnostic_pointer.v1","cycle_id":cycle_id,"snapshot_manifest":ref,
                     "snapshot_path":str(snapshot),"manifest_digest":manifest_digest,"manifest_path":str(manifest_path),"source_generation":source,
                     "release_proof":False,"acceptance_eligible":False,"final_broker_terminal":{"path":str(owner/"terminal.json"),"digest":terminal}}
            write(root/"broker-process-exit-current.json",pointer)
            check=cycle.published_local_merge_cycle
            self.assertEqual(check(repo,source,head,base,cycle_doc),manifest_digest)
            def republish(updated):
                # Re-seal the foreign result too: these refusals exercise semantics even with valid digests.
                file("development-cycle.json", updated)
                def read(path):
                    return json.loads((repo/path).read_bytes())
                manifest=read(manifest_path)
                manifest["files"]=list(rows.values())
                manifest_sha=write(manifest_path, manifest)
                pubdoc = read(owner / "publication.json")
                pubdoc["snapshot_manifest_digest"] = manifest_sha
                pub_sha = write(owner / "publication.json", pubdoc)
                fin = read(owner / "terminal.json")
                fin["snapshot_manifest"]["digest"] = manifest_sha
                fin["owner_artifacts"]["publication_digest"] = pub_sha
                pointer["final_broker_terminal"]["digest"]=write(owner/"terminal.json",fin)
                pointer["snapshot_manifest"]["digest"]=pointer["manifest_digest"]=manifest_sha
                write(root/"broker-process-exit-current.json",pointer)
            for field,value in (("verdict","pass"),("parent_closeout_accepted",True),("release_proof",True),
                                ("functional_acceptance_eligible",False),("source_generation","stale"),("phases",[])):

                with self.subTest(field=field), self.assertRaises(ValueError):
                    bad = deepcopy(cycle_doc)
                    bad[field] = value
                    republish(bad)
                    check(repo,source,head,base,bad)
            republish(cycle_doc)
            write(root/"live/development-cycle-live-requirements.json",{"altered":True})
            with self.assertRaises(ValueError):
                check(repo,source,head,base,cycle_doc)
            write(root/"live/development-cycle-live-requirements.json",{})
            write(owner/"publication.json",{"foreign":True})
            with self.assertRaises(ValueError):
                check(repo,source,head,base,cycle_doc)

    def test_retired_command_cannot_start_a_flight(self):
        with patch.object(sys, "argv", ["dev", "feedback", "--storage-limit-bytes", "123456"]), \
                patch.object(cycle, "flight") as flight, self.assertRaises(SystemExit) as caught:
            cycle.main()
        self.assertEqual(caught.exception.code, 2)
        flight.assert_not_called()

    def test_run_stops_when_source_changes_during_the_capture(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cycle, "ROOT", Path(tmp)), \
                patch.object(cycle, "source", side_effect=["a", "b"]), patch.object(cycle, "capture") as cap, \
                patch.object(cycle, "flight") as flight, patch.object(sys, "argv", ["dev", "run"]), \
                contextlib.redirect_stderr(io.StringIO()):
            previous = Path.cwd()
            try:
                self.assertEqual(cycle.main(), 1)
                self.assertEqual(cap.call_count, 1)
                flight.assert_not_called()
            finally:
                os.chdir(previous)

    def test_live_cycle_can_reserve_before_launch_or_defer_to_the_live_phase(self):
        for extra, expected in (([], ["--defer-live", "--wait-secs", "1800"]),
                                (["--merge-gates", "--local-merge-warnings"], ["--defer-live", "--wait-secs", "1800"]),
                                (["--reserve-guest-first"], ["--wait-secs", "7200"])):
            with self.subTest(args=extra), tempfile.TemporaryDirectory() as tmp, \
                    patch.object(cycle, "ROOT", Path(tmp)), patch.object(cycle, "source", return_value="same"), \
                    patch.object(cycle, "capture"), patch.object(cycle, "git", return_value="") as git, \
                    patch.object(cycle.subprocess, "run") as run, \
                    patch.object(sys, "argv", ["dev", "run", "--ensure-target", *extra]):
                previous = Path.cwd()
                try:
                    self.assertEqual(cycle.main(), 0)
                    run.assert_called_once()
                    git.assert_called_once_with(cycle.ROOT, "diff", "--name-only", "--no-renames", "--end-of-options", "HEAD", "--")
                    command = run.call_args.args[0]
                    self.assertEqual(command[3:command.index("--")],
                                     ["scripts/kagiroi_guest_slot.py", *expected])
                    self.assertEqual(command[-1], "--ensure-target")
                    self.assertEqual("--local-merge-warnings" in command, "--local-merge-warnings" in extra)
                finally:
                    os.chdir(previous)

    def test_merge_check_runs_the_merge_stage_and_the_exhaustive_set_only_on_request(self):
        for argv, expected in ((["check"], ("development", "HEAD")),
                               (["merge-check"], ("merge", "master")),
                               (["merge-check", "--exhaustive"], ("exhaustive", "master"))):
            with patch.object(cycle, "staged_check") as check, patch.object(sys, "argv", ["dev", *argv]):
                self.assertEqual(cycle.main(), 0)
            check.assert_called_once_with(*expected)
        for argv in (["check", "--exhaustive"], ["merge", "--exhaustive", "--candidate-checkout", "/c"]):
            with patch.object(cycle, "staged_check") as check, patch.object(sys, "argv", ["dev", *argv]), \
                    contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                cycle.main()
            check.assert_not_called()

    def test_stale_cargo_input_stops_before_the_first_build_and_never_writes_a_pin(self):
        import hashlib
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory).resolve()
            ledger = repo / cycle.POLICY / "kernel_linux_policy_backflow_counts.txt"
            ledger.parent.mkdir(parents=True)
            original = b"[workspace]\n"
            pin = hashlib.sha256(original).hexdigest()
            rows = f"cargo_authority|Cargo.toml|{pin}\n"
            ledger.write_text(rows)
            (repo / "Cargo.toml").write_bytes(original + b"# changed\n")
            with patch.object(cycle, "revision", return_value="base"), patch.object(
                    cycle, "checked_head", return_value="head"), patch.object(cycle, "flight") as flight:
                with self.assertRaisesRegex(ValueError, "Cargo authority .* drifted"):
                    cycle.staged_check("merge", "base", repo, include_live=True)
                flight.assert_not_called()
            self.assertEqual(ledger.read_text(), rows)
            (repo / "Cargo.toml").write_bytes(original)
            cycle.reject_stale_cargo_inputs(repo)

    def test_only_development_runs_the_small_planner_and_never_retries_a_refusal(self):
        for stage, tool in (("development", ["kagiroi_dev_controller", "--"]),
                            ("merge", ["xtask", "--", "autogenesis"]),
                            ("exhaustive", ["xtask", "--", "autogenesis"])):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as directory, \
                    patch.object(cycle, "revision", return_value="a" * 40), \
                    patch.object(cycle, "source", return_value="gen"), \
                    patch.object(cycle, "checked_head", return_value="b" * 40), \
                    patch.object(cycle, "development_inputs", return_value=(True, False)), \
                    patch.object(cycle.subprocess, "run"), \
                    patch.object(cycle, "flight", side_effect=subprocess.CalledProcessError(78, ["broker"])) as flight:
                repo = Path(directory)
                with self.assertRaises(subprocess.CalledProcessError):
                    cycle.staged_check(stage, "HEAD", repo)
                area, = (repo / "out/review/verification-stages").iterdir()
                flight.assert_called_once_with(
                    "verification-" + stage, 600 if stage == "development" else 3600,
                    ["cargo", "run", "--package", *tool, "gate-plan", "--base", "a" * 40,
                     "--artifact-dir", str(area.relative_to(repo)), "--verification-stage", stage,
                     "--run-invalidated", *(["--full"] if stage == "exhaustive" else [])], cwd=repo)

    def test_candidate_launcher_verifies_before_advancing_an_older_master(self):
        selector = "macos-27.2.1-sdk-27.2"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            destination, candidate = root / "destination", root / "candidate"
            subprocess.run(["git", "init", "-q", "-b", "master", destination], check=True)
            identity = ("-c", "user.name=Kagiroi Test", "-c", "user.email=kagiroi@example.invalid",
                        "-c", "commit.gpgsign=false")
            cycle.git(destination, *identity, "commit", "-q", "--allow-empty", "-m", "base")
            base = cycle.revision(destination, "HEAD")
            subprocess.run(["git", "clone", "-q", "--no-local", destination, candidate], check=True)
            cycle.git(candidate, "switch", "-q", "-c", "verification-update")
            cycle.git(candidate, *identity, "commit", "-q", "--allow-empty", "-m", "candidate")
            head = cycle.revision(candidate, "HEAD")
            argv = ["dev", "merge", "--candidate-checkout", str(candidate), "--destination-checkout",
                    str(destination), "--reserve-guest-first"]
            with patch.object(cycle, "ROOT", candidate), patch.object(sys, "argv", argv):
                with patch.object(cycle, "staged_check", side_effect=ValueError("gate stopped")), \
                        contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(cycle.main(), 1)
                    self.assertEqual(cycle.revision(destination, "master"), base)
                def verify(*args, **kwargs):
                    # A different integration can publish while this candidate runs.
                    with (destination / ".git/kagiroi-merge.lock").open("a") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    return {"base": base, "git": {"commit": head}}

                # A shallow history can leave master untouched even when git exits zero.
                real_git = cycle.git

                def no_fast_forward(repo, *args):
                    return "" if args[0] == "merge" else real_git(repo, *args)

                with patch.object(cycle, "staged_check", side_effect=verify), \
                        patch.object(cycle, "git", side_effect=no_fast_forward), \
                        contextlib.redirect_stderr(io.StringIO()) as error:
                    self.assertEqual(cycle.main(), 1)
                    self.assertIn(head, error.getvalue())
                    self.assertEqual(cycle.revision(destination, "master"), base)

                with patch.object(cycle, "staged_check", side_effect=verify) as check:
                    self.assertEqual(cycle.main(), 0)
                    check.assert_called_once_with("merge", base, candidate, include_live=True,
                                                  reserve_guest_first=True)
            self.assertEqual(cycle.revision(destination, "master"), head)
            self.assertEqual(cycle.git(candidate, "branch", "--show-current"), "verification-update")

    def test_warm_builds_what_a_new_lane_is_seeded_with_and_stops_at_a_failure(self):
        with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", ["dev", "warm"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual([call.args[:3] for call in flight.call_args_list], [
            ("warm-xtask", 1800, ["cargo", "build", "--package", "xtask"]),
            ("warm-workspace", 1800, ["cargo", "check", "--workspace"])])
        failed = subprocess.CalledProcessError(75, ["broker"])
        with patch.object(cycle, "flight", side_effect=failed) as flight, patch.object(sys, "argv", ["dev", "warm"]):
            self.assertEqual(cycle.main(), 75)
        flight.assert_called_once()
        with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", ["dev", "warm", "--base", "master"]), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            cycle.main()
        flight.assert_not_called()

    def test_desktop_stops_at_once_beside_a_work_server_of_this_checkout(self):
        shown = io.StringIO()
        with patch.object(cycle, "workbench_server_here", return_value=4242), \
                patch.object(cycle, "flight") as flight, patch.object(subprocess, "run"), \
                patch.object(sys, "argv", ["dev", "desktop", "--workbench", "127.0.0.1:12081"]), \
                contextlib.redirect_stderr(shown):
            self.assertEqual(cycle.main(), 75)
        flight.assert_not_called()
        self.assertIn("作業サーバー（プロセス 4242）", shown.getvalue())
        self.assertIn("--placement", shown.getvalue())
        # Only a live flight of this checkout is asked for the server it started.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            asked = []

            def server(broker):
                asked.append(broker)
                return 99

            self.assertIsNone(cycle.workbench_server_here(root, server))
            active = root / ".git/kagiroi/build-broker/active.json"
            active.parent.mkdir(parents=True)
            active.write_text(json.dumps({"pid": os.getpid()}))
            self.assertEqual(cycle.workbench_server_here(root, server), 99)
            gone = subprocess.Popen([sys.executable, "-c", "pass"])
            gone.wait()
            active.write_text(json.dumps({"pid": gone.pid}))
            self.assertIsNone(cycle.workbench_server_here(root, server))
            active.write_text("{")
            self.assertIsNone(cycle.workbench_server_here(root, server))
            self.assertEqual(asked, [os.getpid()])

    @patch.object(cycle, "workbench_server_here", return_value=None)
    def test_cpp_desktop_is_offline_and_can_prepare_either_profile_without_a_vm(self, _server):
        with patch.object(cycle, "prepare_desktop_image") as prepare, patch.object(cycle,"flight") as flight:
            for cpp in (True, False):
                with patch.object(sys, "argv", ["dev", "desktop", "--prepare-only"] + (["--cpp-guest"] if cpp else [])):
                    self.assertEqual(cycle.main(),0)
                    prepare.assert_called_with(cpp, None)
            flight.assert_not_called()
            self.prepare_updates.assert_not_called()
            with patch.object(sys, "argv", ["dev","desktop","--cpp-guest","--renderer","cpu"]), \
                 patch.dict(os.environ, {}, clear=True):
                self.assertEqual(cycle.main(),0)
                self.assertEqual(flight.call_args.kwargs["env"]["DISPLAYOS_FEATURES"], "cpp-notes")
                prepare.assert_called_with(True, None)
                args = flight.call_args.args[2]
                self.assertEqual(args[-4:], ["--desktop","--desktop-renderer","cpu","--cpp-guest"])
                self.assertNotIn("--with-net",args)
            for forbidden in (["check","--cpp-guest"], ["run","--prepare-only"],
                              ["desktop","--cpp-guest","--workbench","127.0.0.1:1234"],
                              ["desktop","--cpp-guest","--codex-native-package","cli"],
                              ["desktop","--prepare-only","--timeout-secs","60"]):
                with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()), \
                     patch.object(sys, "argv", ["dev",*forbidden]):
                    cycle.main()
            self.assertEqual(prepare.call_count,3)
            self.assertEqual(flight.call_count,1)

    @patch.object(cycle, "workbench_server_here", return_value=None)
    def test_x64_desktop_restricts_both_the_query_and_the_boot_to_the_named_collection(self, _server):
        argv = ["dev", "desktop", "--renderer", "cpu", "--x64-guest", "tools"]
        with patch.object(cycle, "prepare_desktop_image") as prepare, patch.object(cycle, "flight") as flight:
            for cpp in (False, True):
                with patch.object(sys, "argv", argv+(["--cpp-guest"] if cpp else [])):
                    self.assertEqual(cycle.main(), 0)
                    prepare.assert_called_with(cpp, "tools")
                    args = flight.call_args.args[2]
                    self.assertEqual(args[-2:], ["--x64-guest", "tools"])
                    self.assertEqual("--cpp-guest" in args, cpp)
                    self.assertNotIn("--with-net", args)
            for extra in (["--workbench", "127.0.0.1:1234"], ["--codex-native-package", "cli"]):
                with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()), \
                        patch.object(sys, "argv", argv+extra):
                    cycle.main()
            self.assertEqual(flight.call_count, 2)
            self.assertEqual(prepare.call_count, 2)
        with patch.object(cycle, "flight") as flight, self.assertRaises(ValueError):
            cycle.prepare_desktop_image(False, "../wrong")
        flight.assert_not_called()

    def test_x64_desktop_refuses_another_label_or_extra_builder_option(self):
        expected = dict(schema="kagiroi.dawn.x64_guest.v1", label="tools", runner_sha256="c"*64)
        query = dict(schema="kagiroi.compat_rootfs.freshness.v1", state="stale", bound_flight=True,
                     expected_inputs=dict(schema="kagiroi.compat_rootfs.builder_inputs.v1", x64_guest=expected),
                     reasons=["x64_guest_inputs_changed"], materialize_scope="compat-rootfs-materialize",
                     materialize_argv=["python3", "scripts/build_compat_rootfs.py", "--keep-cache",
                                       "--x64-guest", "tools"])
        with tempfile.TemporaryDirectory() as tmp, patch.object(cycle, "ROOT", Path(tmp)):
            def check(report):
                def run(scope, timeout, command, *, cwd):
                    self.assertEqual(scope, "compat-rootfs-query")
                    self.assertEqual(command[-2:], ["--x64-guest", "tools"])
                    out = cwd / command[command.index("--out")+1]
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_text(json.dumps(report))
                    raise subprocess.CalledProcessError(3, command)
                with patch.object(cycle, "flight", side_effect=run):
                    return cycle.desktop_image_query(False, "tools")
            self.assertEqual(check(query), query["materialize_argv"])
            for data in (None, {}, dict(expected, runner_sha256=""), dict(expected, label="other")):
                with self.assertRaises(ValueError):
                    check(dict(query, expected_inputs=dict(query["expected_inputs"], x64_guest=data)))
            with self.assertRaises(ValueError):
                check(dict(query, materialize_argv=query["materialize_argv"]+["--out", "other"]))

    def test_cpp_image_builder_uses_only_the_validated_query_and_rechecks_once(self):
        url = "https://github.com/converghub/Kagiroi.git"
        args = ["python3","scripts/build_compat_rootfs.py","--keep-cache",
                "--agent-workspace-remote-url",url,"--cpp-guest"]
        query = dict(schema="kagiroi.compat_rootfs.freshness.v1", state="stale", bound_flight=True,
                     expected_inputs=dict(schema="kagiroi.compat_rootfs.builder_inputs.v1",
                                          cpp_guest={"source":"a"*64},
                                          agent_workspace_remote_url_sha256=cycle.hashlib.sha256(url.encode()).hexdigest()),
                     reasons=["cpp_guest_inputs_changed"], materialize_scope="compat-rootfs-materialize",
                     materialize_argv=args)
        fresh = dict(query, state="fresh", reasons=[], rootfs_sha256="b"*64)
        with tempfile.TemporaryDirectory() as tmp, patch.object(cycle,"ROOT",Path(tmp)):
            path = Path(tmp)/"dist/compat/rootfs.cpio"
            path.parent.mkdir(parents=True)
            path.write_bytes(b"old image")
            def provision(reports):
                calls = []
                def run(scope, timeout, command, *, cwd):
                    self.assertEqual(cwd,Path(tmp))
                    calls.append((scope,command))
                    if scope == "compat-rootfs-query":
                        status,report = reports.pop(0)
                        out = cwd/command[command.index("--out")+1]
                        out.parent.mkdir(parents=True,exist_ok=True)
                        self.assertFalse(out.exists())
                        out.write_text(json.dumps(report))
                        if status:
                            raise subprocess.CalledProcessError(status, command)
                with patch.object(cycle,"flight",side_effect=run):
                    cycle.prepare_desktop_image(True)
                return calls
            calls = provision([(3,query),(0,fresh)])
            self.assertEqual([k for k,_ in calls], ["compat-rootfs-query","compat-rootfs-materialize",
                                                     "compat-rootfs-query"])
            self.assertEqual(calls[1][1], args)
            self.assertEqual(len(provision([(0,fresh)])),1)
            for malformed in (dict(query, materialize_argv=args+["--out","other"]),
                              dict(query,materialize_argv=args[:4]+[url+"-other"]+args[5:]),
                              dict(query, expected_inputs={}),dict(query,bound_flight=False),
                              dict(query,reasons=["windows_guest_inputs_changed"]),
                              dict(query,reasons=["inputs_stamp_rootfs_mismatch"]),
                              dict(query,materialize_scope="desktop"), fresh):
                with self.assertRaises(ValueError):
                    provision([(3,malformed)])
            with self.assertRaises(ValueError):
                provision([(3,query),(3,query)])
            with self.assertRaises(subprocess.CalledProcessError):
                provision([(1,query)])
            self.assertEqual(path.read_bytes(),b"old image")

    @patch.object(cycle, "workbench_server_here", return_value=None)
    def test_desktop_starts_one_interactive_run_and_lets_the_run_choose_who_draws(self, _server):
        run = ["cargo", "run", "--package", "xtask", "--", "--arch", "aarch64", "run", "--desktop",
               "--desktop-renderer"]
        with patch.object(cycle, "flight") as flight, patch.object(subprocess, "run") as provider, \
                patch.object(sys, "argv", ["dev", "desktop"]):
            self.assertEqual(cycle.main(), 0)
        (scope, timeout, command), options = flight.call_args
        self.assertEqual((scope, timeout, command), ("desktop", 14400, run + ["auto"]))
        self.prepare_updates.assert_called_once_with()
        self.assertEqual(options["cwd"], cycle.ROOT)
        if sys.platform == "darwin":
            self.assertEqual(options["env"]["KAGIROI_QEMU_ACCEL"], "hvf")
        # The provider is asked for once; its absence must not stop the run.
        self.assertEqual(provider.call_args.args[0][1], "scripts/kagiroi_dawn_provider.py")
        self.assertNotIn("check", provider.call_args.kwargs)
        with patch.object(cycle, "flight") as flight, patch.object(subprocess, "run") as provider, \
                patch.object(sys, "argv", ["dev", "desktop", "--renderer", "cpu", "--timeout-secs", "600"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual(flight.call_args.args, ("desktop", 600, run + ["cpu"]))
        provider.assert_not_called()
        # Without a workbench nothing about one is passed; with it, also when this session ends.
        with patch.object(cycle, "flight") as flight, patch.object(subprocess, "run"), \
                patch.object(cycle.time, "time", return_value=1_796_072_400.5), \
                patch.object(sys, "argv", ["dev", "desktop", "--renderer", "cpu", "--timeout-secs", "600",
                                           "--workbench", "127.0.0.1:12081"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual(flight.call_args.args[2], run + [
            "cpu", "--workbench", "127.0.0.1:12081", "--session-ends-unix-ms", "1796073000500"])
        with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", [
                "dev", "desktop", "--renderer", "cpu", "--codex-native-package", "codex.tgz"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual(flight.call_args.args[2], run + [
            "cpu", "--with-net", "--dawn-codex-workspace", "--codex-native-package",
            str(Path("codex.tgz").resolve())])
        # A display size goes to the run, which builds for it and sizes the device.
        with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", [
                "dev", "desktop", "--renderer", "cpu", "--res", "1920x1080"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual(flight.call_args.args[2], run + ["cpu", "--res", "1920x1080"])
        with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", [
                "dev", "desktop", "--renderer", "cpu", "--res", "2560x1440", "--start-res", "1280x720"]):
            self.assertEqual(cycle.main(), 0)
        self.assertEqual(flight.call_args.args[2], run + [
            "cpu", "--res", "2560x1440", "--desktop-start-res", "1280x720"])
        for scale in ("1", "1.25", "1.5", "1.75", "2", "2.0", "1.50", "3", "3.00", "4", "4.0"):
            with patch.object(cycle, "flight") as flight, patch.object(sys, "argv", [
                    "dev", "desktop", "--renderer", "cpu", "--res", "1920x1080", "--scale", scale]):
                self.assertEqual(cycle.main(), 0)
            self.assertEqual(flight.call_args.args[2], run + [
                "cpu", "--res", "1920x1080", "--scale", scale])

        # What is saved goes to the desktop for as long as it runs, however it ends.
        package = str(cycle.ROOT / "apps/live_swap")
        for told, watched in (([], []), (["desktop", package], ["desktop", package])):
            with patch.object(cycle, "flight", side_effect=OSError) as flight, \
                    patch.object(subprocess, "Popen") as watcher, contextlib.redirect_stderr(io.StringIO()), \
                    patch.object(sys, "argv", ["dev", "desktop", "--renderer", "cpu", "--watch", *told]):
                self.assertEqual(cycle.main(), 1)
            self.assertEqual(watcher.call_args.args[0][2:], ["scripts/kagiroi_update.py", "watch", *watched])
            flight.assert_called_once()
            watcher.return_value.terminate.assert_called_once_with()
        with patch.object(cycle, "flight") as flight, patch.object(subprocess, "Popen") as watcher, \
                contextlib.redirect_stderr(io.StringIO()), \
                patch.object(sys, "argv", ["dev", "desktop", "--renderer", "cpu", "--watch", "no/such/folder"]):
            self.assertEqual(cycle.main(), 1)
        flight.assert_not_called()
        watcher.assert_not_called()

        failed = subprocess.CalledProcessError(78, ["broker"])
        with patch.object(cycle, "flight", side_effect=failed), patch.object(subprocess, "run"), \
                patch.object(sys, "argv", ["dev", "desktop"]):
            self.assertEqual(cycle.main(), 78)
        for wrong in (["desktop", "--base", "master"], ["desktop", "--timeout-secs", "0"],
                      ["check", "--renderer", "cpu"], ["warm", "--timeout-secs", "5"],
                      ["check", "--codex-native-package", "codex.tgz"],
                      ["check", "--workbench", "127.0.0.1:12081"],
                      ["check", "--start-res", "1280x720"], ["desktop", "--start-res", "wide"],
                      ["check", "--watch"], ["desktop", "--prepare-only", "--watch"],
                      ["check", "--scale", "1.5"], ["desktop", "--scale", "1.1"],
                      ["desktop", "--scale", "5"], ["desktop", "--scale", "3.25"], ["desktop", "--scale", "0.75"],
                      ["desktop", "--scale", "150%"], ["desktop", "--scale", "1.5x"],
                      ["desktop", "--scale", "2.25"], ["desktop", "--scale", ""],
                      ["check", "--res", "1920x1080"], ["desktop", "--res", "wide"],
                      ["desktop", "--res", "0x1080"]):
            with patch.object(cycle, "flight") as flight, patch.object(subprocess, "run"), \
                    patch.object(sys, "argv", ["dev", *wrong]), contextlib.redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit):
                cycle.main()
            flight.assert_not_called()

    def test_bootstrap_stop_requires_this_runs_unique_complete_diagnostic_line(self):
        stop = (b"[ORCH][BOOT] native bootstrap stopped reason=StorageEndpointUnavailable "
                b"role=diagnostic_fallback acceptance_eligible=0 release_proof=0")
        with tempfile.TemporaryDirectory() as tmp, patch.object(recorder, "ROOT", Path(tmp).resolve()), \
                patch.object(recorder.time, "time_ns", return_value=100_000_000):
            root = recorder.ROOT
            logs = root / "out/logs"
            logs.mkdir(parents=True)
            out = root / "out/review/probe"
            out.mkdir(parents=True)
            log = out / "run.log"
            reader = f"ℹ️ serial-fifo: reader start ({root}/out/run/serial-run-42-100000.out)"
            path = logs / "serial.fifo-42-100000.log"
            prior = logs / "serial.fifo-41-100000.log"
            prior.write_bytes(stop + b"\n")
            checker = recorder.BootstrapStop(out)
            path.write_bytes(stop + b"\n")
            for line in ("", "preview " + reader + "\n", reader, reader + "\n" + reader + "\n",
                         reader.replace("out/run", "other/run") + "\n",
                         reader.replace("42-", "41-") + "\n", reader.replace("100000", "99999") + "\n"):
                log.write_text(line)
                checker.check()
            log.write_text(reader + "\n")
            other = logs / "serial.fifo-42-100001.log"
            other.write_bytes(stop + b"\n")
            checker.check()
            other.unlink()
            path.write_bytes(b"quoted " + stop + b"\n" + stop + b" extra\n"
                             + stop.replace(b"stopped", b"starting") + b"\n"
                             + stop.replace(b"Unavailable", b"Pending") + b"\n"
                             + stop.replace(b"release_proof=0", b"release_proof=1") + b"\n"
                             + b"x" * 1000)
            checker.check()
            with path.open("ab") as stream:
                stream.write(stop + b"\n" + stop[:21])
            checker.check()
            with path.open("ab") as stream:
                stream.write(stop[21:] + b"\r")
            checker.check()
            with path.open("ab") as stream:
                stream.write(b"\n")
            with self.assertRaisesRegex(recorder.RecordError, "StorageEndpointUnavailable"):
                checker.check()
            self.assertEqual(recorder.GuestSync(out).path, path)
            # A replacement may not continue the original reader's partial line.
            path.rename(logs / "old.log")
            path.write_bytes(b"x" * checker.offset + b"\n" + stop + b"\n")
            checker.check()

    def test_bootstrap_stop_quits_and_collects_before_input(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(recorder, "ROOT", Path(tmp).resolve()), \
                patch.object(recorder.time, "time_ns", return_value=100_000_000), \
                patch.object(recorder.subprocess, "Popen") as popen, \
                patch.object(recorder, "Qmp") as connect, patch.object(recorder, "record") as record, \
                patch.object(recorder.time, "sleep", side_effect=AssertionError("unexpected retry")):
            root = recorder.ROOT
            script = root / "input.json"
            script.write_text(json.dumps({"version": 1, "steps": [
                {"op": "text", "text": "a"}, {"op": "wait", "ms": 10}]}))
            private = root / "private"
            private.mkdir()
            (private / "qmp.sock").touch()
            out = root / "out/review/record"
            (root / "out/logs").mkdir(parents=True)
            def launch(*args, stdout, **kwargs):
                stdout.write(f"ℹ️ serial-fifo: reader start ({root}/out/run/serial-run-42-100000.out)\n".encode())
                stdout.flush()
                (root / "out/logs/serial.fifo-42-100000.log").write_bytes(recorder.BootstrapStop.STOP + b"\n")
                return popen.return_value
            popen.side_effect = launch
            popen.return_value.poll.return_value = None
            errors = io.StringIO()
            with patch.object(recorder.tempfile, "mkdtemp", return_value=str(private)), \
                    contextlib.redirect_stderr(errors):
                code = recorder.main(["record", "--out", str(out), "--script", str(script),
                                      "--renderer", "cpu", "--windows-guest", "--no-video"])
            self.assertEqual(code, 1)
            self.assertIn("StorageEndpointUnavailable", errors.getvalue())
            self.assertEqual([call.args[0] for call in connect.return_value.command.call_args_list],
                             ["screendump", "quit"])
            connect.return_value.send.assert_not_called()
            record.assert_not_called()
            popen.return_value.wait.assert_called_once_with(timeout=60)
            self.assertFalse(private.exists())
            self.assertFalse((out / "index.json").exists())
            self.assertFalse((out / "input-started").exists())

    def test_a_successful_quit_cannot_hide_a_rejected_dawn_shader_or_draw(self):
        prefix = [b"QEMU command: local desktop\n", b"rendering ready\n"]
        for error in [
            b"Expected `DCL', `IMM' or a labelError assigning TGSI\n",
            b'vrend_decode_ctx_submit_cmd: context error reported 2 "kagiroi-compose" Illegal command buffer 2098177\n',
            b'vrend_decode_create_surface_common: context error reported 5 "kagiroi-compose" Illegal resource 21\n',
        ]:
            with self.assertRaisesRegex(recorder.RecordError, "dawn_renderer_rejected: see run.log:3"):
                recorder.reject_renderer_failures(prefix + [error, b"quit\n"])
        recorder.reject_renderer_failures(prefix + [
            b'vrend_decode_ctx_submit_cmd: context error reported 1 "other" unrelated\n',
            b"assigning TGSI\n",
        ])

    def test_offline_measurement_does_not_consume_a_concurrent_boot_record(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(recorder, "ROOT", Path(tmp).resolve()), \
                patch.object(recorder.time, "time_ns", return_value=100_000_000):
            root = recorder.ROOT
            out = root / "out/review/current"
            local = out / "logs"
            shared = root / "out/logs"
            for directory in (local, shared):
                directory.mkdir(parents=True)
            (out / "run.log").write_text(f"serial-fifo: reader start ({root}/out/run/serial-run-42-100000.out)\n")
            checker = recorder.BootstrapStop(out, local)
            name = "serial.fifo-42-100000.log"
            (shared / name).write_bytes(recorder.BootstrapStop.STOP + b"\n")
            checker.check()
            (local / name).write_bytes(recorder.BootstrapStop.STOP + b"\n")
            with self.assertRaises(recorder.RecordError):
                checker.check()

    def test_offline_measurement_is_bounded_by_the_flight_and_deadline(self):
        class Flight:
            code = None

            def poll(self):
                return self.code

        flight = Flight()
        ticks = iter([False, True])
        with patch.object(recorder.time, "monotonic", return_value=10), \
                patch.object(recorder.time, "sleep") as wait:
            recorder.wait_for_measurement(flight, lambda: next(ticks), 11)
            wait.assert_called_once_with(0.5)
            with self.assertRaisesRegex(recorder.RecordError, "timed_out"):
                recorder.wait_for_measurement(flight, lambda: True, 10)
            flight.code = 0
            with self.assertRaisesRegex(recorder.RecordError, "guest_ended"):
                recorder.wait_for_measurement(flight, lambda: True, 11)

    def test_measurement_observer_cannot_be_used_for_a_network_or_release_run(self):
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "script.json"
            script.write_text(json.dumps({"version": 1, "steps": [{"op": "wait", "ms": 1}]}))
            base = ["record", "--out", folder, "--script", str(script),
                    "--renderer", "cpu", "--input-only", "--headless", "--no-build"]
            for extra in ([], ["--with-net"], ["--release"], ["--windows-guest"]):
                args = base + (["--desktop-disk", folder] + extra if extra else [])
                with contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(recorder.main(args, measurement_ready=lambda: True), 1)
                self.assertIn("measurement_requires_prebuilt_offline_guest_disk", err.getvalue())

    def test_isolated_rebuild_logs_cannot_enable_observation_or_networking(self):
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "script.json"
            script.write_text(json.dumps({"version": 1, "steps": [{"op": "wait", "ms": 1}]}))
            base = ["record", "--out", folder, "--script", str(script),
                    "--renderer", "cpu", "--input-only", "--headless", "--desktop-disk", folder]
            for extra in (["--no-build"], ["--with-net"], ["--release"], ["--windows-guest"], []):
                with contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(recorder.main(base + extra, rebuild_logs=True,
                                                   measurement_ready=None if extra else lambda: True), 1)
                self.assertIn("rebuild_logs_require_offline_build", err.getvalue())

    def test_private_build_uses_only_the_trial_and_local_target(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            work = root / "out/review/trial"
            work.mkdir(parents=True, mode=0o700)
            scratch = work / "scratch"
            scratch.mkdir(mode=0o700)
            with patch.object(recorder, "ROOT", root):
                for label in ("baseline", "step-0/measure", "step-1/rebuild", "step-2/certify"):
                    out = work / label / "boot"
                    env = {}
                    recorder.trial_build_environment(env, out, scratch)
                    self.assertEqual(env, {"KAGIROI_OUT_DIR": str(scratch),
                                           "CARGO_TARGET_DIR": str(root / "out/cargo")})
                    with self.assertRaisesRegex(recorder.RecordError, "environment"):
                        recorder.trial_build_environment(env, out, scratch)
                for bad in ("step-3/rebuild", "measure", "step-1/view"):
                    with self.assertRaisesRegex(recorder.RecordError, "path"):
                        recorder.trial_build_environment({}, work / bad / "boot", scratch)
                scratch.chmod(0o755)
                with self.assertRaisesRegex(recorder.RecordError, "owner"):
                    recorder.trial_build_environment({}, out, scratch)
                scratch.chmod(0o700)
                (scratch / "images").symlink_to(root)
                with self.assertRaisesRegex(recorder.RecordError, "path"):
                    recorder.trial_build_environment({}, out, scratch)

    def test_observation_contains_only_the_current_guest_pixels(self):
        class Display:
            def command(self, name, *, filename, device, head):
                self.query = name, device, head
                self.path = Path(filename)
                self.path.write_bytes(self.frame)

        device = Display()
        with tempfile.TemporaryDirectory() as folder, patch.object(recorder, "WIDTH", 2), \
                patch.object(recorder, "HEIGHT", 1):
            path = Path(folder)
            device.frame = b"P6\n2 1\n255\nABCDEF"
            self.assertEqual(recorder.measurement_pixels(device, path), b"ABCDEF")
            self.assertEqual(device.query, ("screendump", "video0", 0))
            self.assertFalse(device.path.exists())
            device.frame = device.frame[:-1]
            with self.assertRaisesRegex(recorder.RecordError, "invalid_observation_frame"):
                recorder.measurement_pixels(device, path)
            self.assertFalse(device.path.exists())
            device.path.write_bytes(b"older")
            with self.assertRaisesRegex(recorder.RecordError, "observation_frame_exists"):
                recorder.measurement_pixels(device, path)
            self.assertEqual(device.path.read_bytes(), b"older")

    def test_frame_consumer_requires_offline_measurement_and_stops_at_the_footer(self):
        class Guest:
            def poll(self):
                return None

        samples = []
        ticks = iter((False, False, True))
        with patch.object(recorder.time, "monotonic", return_value=10), \
                patch.object(recorder.time, "sleep"):
            recorder.wait_for_measurement(Guest(), lambda: next(ticks), 11, sample=samples.append)
        self.assertEqual(samples, [False, True])
        with tempfile.TemporaryDirectory() as folder:
            script = Path(folder) / "script.json"
            script.write_text(json.dumps({"version": 1, "steps": [{"op": "wait", "ms": 1}]}))
            args = ["record", "--out", folder, "--script", str(script),
                    "--input-only", "--headless", "--no-build", "--renderer", "cpu"]
            for more, ready in [([], None), (["--with-net"], lambda: True)]:
                with contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(recorder.main(args + more, measurement_ready=ready,
                                                   measurement_frame=lambda *a: None), 1)
                self.assertIn("offline", err.getvalue())

    def test_a_recording_script_becomes_input_and_recording_time(self):
        actions = recorder.compile_script({"version": 1, "steps": [
            {"op": "wait", "ms": 500}, {"op": "text", "text": "a B!"}, {"op": "key", "chord": ["ctrl", "k"]},
            {"op": "move", "x": 10, "y": 20}, {"op": "button", "button": "left", "down": True},
            {"op": "move", "x": 4, "y": 25}, {"op": "button", "button": "left", "down": False},
            {"op": "capture", "count": 3, "interval_ms": 0}]})

        def key(code, down):
            return {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": code}}}

        def rel(dx, dy):
            return [
                {"type": "rel", "data": {"axis": "x", "value": dx}},
                {"type": "rel", "data": {"axis": "y", "value": dy}},
            ]

        self.assertEqual(actions, [
            ("record", 500),
            ("input", [key("a", True), key("a", False)]),
            ("input", [key("spc", True), key("spc", False)]),
            ("input", [key("shift", True), key("b", True), key("b", False), key("shift", False)]),
            ("input", [key("shift", True), key("1", True), key("1", False), key("shift", False)]),
            ("input", [key("ctrl", True), key("k", True), key("k", False), key("ctrl", False)]),
            # A relative pointer is parked in the corner once and counted from there.
            ("input", rel(-16000, -16000)), ("input", rel(10, 20)),
            ("input", [{"type": "btn", "data": {"down": True, "button": "left"}}]),
            ("input", rel(-6, 5)),
            ("input", [{"type": "btn", "data": {"down": False, "button": "left"}}]),
            ("record", 990)])
        # The wheel turns by ticks, one press each, as in the Dawn input scripts.
        def wheel(button):
            return ("input", [{"type": "btn", "data": {"down": True, "button": button}}])

        self.assertEqual(
            recorder.compile_script({"version": 1, "steps": [
                {"op": "wheel", "ticks": 2}, {"op": "wheel", "ticks": -1}, {"op": "wait", "ms": 1}]}),
            [wheel("wheel-up"), wheel("wheel-up"), wheel("wheel-down"), ("record", 1)])
        # A key may be held over other steps, as Alt is over a lap of Tabs.
        self.assertEqual(
            recorder.compile_script({"version": 1, "steps": [
                {"op": "hold", "key": "alt", "down": True}, {"op": "key", "chord": ["tab"]},
                {"op": "wait", "ms": 300}, {"op": "hold", "key": "alt", "down": False}]}),
            [("input", [key("alt", True)]), ("input", [key("tab", True), key("tab", False)]),
             ("record", 300), ("input", [key("alt", False)])])
        for wrong in ([{"op": "wheel", "ticks": 0}, {"op": "wait", "ms": 1}],
                      [{"op": "wheel", "ticks": 33}, {"op": "wait", "ms": 1}],
                      [{"op": "text", "text": "é"}, {"op": "wait", "ms": 1}],
                      [{"op": "button", "button": "left", "down": True}, {"op": "wait", "ms": 1}],
                      [{"op": "button", "button": "left", "down": False}, {"op": "wait", "ms": 1}],
                      [{"op": "hold", "key": "alt", "down": True}, {"op": "wait", "ms": 1}],
                      [{"op": "hold", "key": "alt", "down": False}, {"op": "wait", "ms": 1}],
                      [{"op": "move", "x": 1280, "y": 0}, {"op": "wait", "ms": 1}],
                      [{"op": "text", "text": "no recording time"}],
                      [{"op": "wait", "ms": recorder.MAX_WAIT_MS + 1}],
                      [{"op": "sleep", "ms": 5}]):
            with self.assertRaises(recorder.RecordError):
                recorder.compile_script({"version": 1, "steps": wrong})
        with self.assertRaises(recorder.RecordError):
            recorder.compile_script({"version": 2, "steps": [{"op": "wait", "ms": 1}]})

    def test_input_is_replayed_only_after_the_guest_took_none_of_it(self):
        class Fake(recorder.Qmp):
            def __init__(self, deliveries):
                self.deliveries, self.used_idx, self.sent = list(deliveries), 100, 0
            def command(self, name, **arguments):
                if name == "x-query-virtio-queue-status":
                    self.path = arguments["path"]
                    return {"used-idx": self.used_idx}
                self.sent += 1
                self.used_idx = (self.used_idx + self.deliveries.pop(0)) & 0xFFFF
                return {}
        events = [{"type": "key"}, {"type": "key"}]
        with patch.object(recorder.time, "sleep"):
            dropped_twice = Fake([0, 0, 3])
            dropped_twice.send(events)
            self.assertEqual((dropped_twice.sent, dropped_twice.path), (3, recorder.KEYBOARD))
            pointer = Fake([3])
            pointer.send([{"type": "rel"}, {"type": "rel"}])
            self.assertEqual((pointer.sent, pointer.path), (1, recorder.POINTER))
            with self.assertRaisesRegex(recorder.RecordError, "partly"):
                Fake([1]).send(events)

    def test_record_checks_the_last_pixel_of_the_same_display_it_starts(self):
        # Stop at the process boundary. No VM or GPU provider is started.
        with tempfile.TemporaryDirectory() as tmp, patch.object(recorder, "ROOT", Path(tmp).resolve()):
            script = recorder.ROOT / "steps.json"
            for args, size in [([], (3840, 2160)), (["--res", "1920x1080"], (1920, 1080)),
                               (["--scale", "1"], (3840, 2160)),
                               (["--scale", "3.00"], (3840, 2160)), (["--scale", "4"], (3840, 2160)),
                               (["--res", "1920x1080", "--scale", "2"], (1920, 1080)),
                               (["--input-only"], (1280, 720)),
                               (["--input-only", "--res", "3840x2160"], (3840, 2160))]:
                width, height = size
                for x, y in [(width - 1, height - 1), (width, 0), (0, height)]:
                    with self.subTest(args=args, point=(x, y)), patch.object(recorder.subprocess, "Popen") as popen, \
                            contextlib.redirect_stderr(io.StringIO()) as errors:
                        script.write_text(json.dumps({"version": 1, "steps": [
                            {"op": "move", "x": x, "y": y}, {"op": "wait", "ms": 1}]}))
                        popen.return_value.poll.return_value = 1
                        out = recorder.ROOT / "out/review" / ("trial-" + "-".join(args))
                        self.assertEqual(recorder.main(["record", "--renderer", "cpu",
                            "--script", str(script), "--out", str(out), *args]), 1)
                        if x == width or y == height:
                            self.assertIn("script_position", errors.getvalue())
                            popen.assert_not_called()
                            continue
                        self.assertIn("run_ended_before_the_guest_started", errors.getvalue())
                        command = popen.call_args.args[0]
                        self.assertEqual(command.count("--res"), 1)
                        self.assertEqual(command.count("--scale"), int("--scale" in args))
                        if "--scale" in args:
                            self.assertEqual(command[command.index("--scale")+1], args[args.index("--scale")+1])
                        self.assertEqual(command[command.index("--res") + 1], "%dx%d" % size)
                        self.assertEqual((recorder.WIDTH, recorder.HEIGHT), recorder.PROFILE_DISPLAY)

    def test_recording_rejects_unsupported_scale_before_opening_a_script(self):
        with self.assertRaisesRegex(SystemExit, "2"), contextlib.redirect_stderr(io.StringIO()):
            recorder.main(["record", "--script", "missing", "--out", "unused", "--scale", "2", "--no-build"])
        for scale in ("0", "1.1", "2.25", "2.5", "3.25", "4.5", "5", "150%", "nan", ""):
            with self.subTest(scale=scale), self.assertRaisesRegex(SystemExit, "2"), contextlib.redirect_stderr(io.StringIO()):
                recorder.main(["record", "--script", "missing", "--out", "unused", "--scale", scale])

    def test_recording_keeps_millisecond_gaps_and_exactly_one_still_tail(self):
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw)
            rows = []
            for i, ms in enumerate([17, 66, 108, 165]):
                path = out / ("%06d.ppm" % i)
                path.write_bytes(b"P6\n1280 720\n255\n" + bytes([i]) * (1280 * 720 * 3))
                rows.append({"ordinal": i + 1, "elapsed_ms": ms, "file": path.name})
            (out / "index.json").write_text(json.dumps({"size": [1280, 720], "frames": rows}))

            def encode(argv):
                lines = (out / "video.txt").read_text().splitlines()
                self.assertEqual(lines.count("option framerate 1000"), 5)
                self.assertEqual([v for v in lines if v.startswith("duration ")],
                                 ["duration 0.049", "duration 0.042", "duration 0.057", "duration 1.500"])
                self.assertEqual(argv[argv.index("-frames:v") + 1], "99")
                return subprocess.CompletedProcess(argv, 0)

            with patch.object(recorder.shutil, "which", return_value="/local/ffmpeg"), \
                    patch.object(recorder.subprocess, "run", side_effect=encode):
                report = recorder.analyze(out)
            self.assertEqual(report["span_ms"], 148)
            self.assertEqual(report["video_timeline"],
                             {"fps": 60, "frames": 99, "tail_ms": 1500, "timeline_ms": 1648})

    def test_a_recording_report_finds_what_changed_and_came_back_at_once(self):
        tiles = (recorder.WIDTH // recorder.TILE) * (recorder.HEIGHT // recorder.TILE)
        rest, gone = [0] * tiles, [0] * tiles
        gone[40], gone[41], gone[72] = 9, 9, 9          # a window missing from three tiles
        caret = [0] * tiles
        caret[5], caret[6] = 1, 1                        # a caret-like change that stays for a while

        def moving(n):
            return [n if t < 4 else 0 for t in range(tiles)]

        times = list(range(0, 4000, 40))
        frames = [rest] * 10 + [gone] + [rest] * 10 + [caret] * 12 + [rest] * 10 + [moving(n) for n in range(1, 11)]
        frames += [rest] * (len(times) - len(frames))
        found = recorder.blinks(frames, times)
        self.assertEqual(len(found), 1)
        self.assertEqual((found[0]["at_ms"], found[0]["first_frame"], found[0]["tiles"]), (400, 11, 3))
        self.assertEqual(found[0]["area"], [320, 40, 400, 120])
        # A single noisy tile stays below the threshold. Even the smallest
        # qualifying blink (two tiles) must be visible in the report.
        one = caret.copy()
        one[6] = 0
        self.assertEqual(recorder.blinks([rest, one, rest], [0, 40, 80]), [])
        minimal = recorder.blinks([rest, caret, rest], [0, 40, 80])
        self.assertEqual([(b["at_ms"], b["tiles"]) for b in minimal], [(40, 2)])
        # Two blinks close together are one episode; far apart they are two.
        twice = [rest] * 5 + [gone, rest, gone] + [rest] * 30 + [gone] + [rest] * 5
        self.assertEqual([b["first_frame"] for b in recorder.blinks(twice, list(range(len(twice))))], [6, 39])
        # The desktop's boot assembly is not a blink: what starts in its first
        # two seconds is left out.
        early = {"at_ms": 1000 + recorder.BOOT_SETTLE_MS - 1}
        late = {"at_ms": 1000 + recorder.BOOT_SETTLE_MS}
        self.assertEqual(recorder.after_boot([early, late], 1000), [late])
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw)
            (out / "frames").mkdir()
            header = b"P6\n%d %d\n255\n" % (recorder.WIDTH, recorder.HEIGHT)
            dark = bytes(recorder.WIDTH * recorder.HEIGHT * 3)
            holed = bytearray(dark)
            stride = recorder.WIDTH * 3
            for row in range(80, 160):
                holed[row * stride + 600:row * stride + 1200] = b"\x40" * 600
            rows = []
            for n, pixels in enumerate([dark, dark, bytes(holed), dark, dark], 1):
                (out / "frames" / ("%06d.ppm" % n)).write_bytes(header + pixels)
                rows.append({"ordinal": n, "elapsed_ms": n * 40, "file": "frames/%06d.ppm" % n})
            (out / "frames/000006.ppm").write_bytes(b"P6\n640 480\n255\n" + bytes(640 * 480 * 3))
            rows.append({"ordinal": 6, "elapsed_ms": 240, "file": "frames/000006.ppm"})
            (out / "index.json").write_text(json.dumps({"frames": rows}))
            # This fixture's frames are all within the boot assembly's time.
            with patch.object(recorder, "BOOT_SETTLE_MS", 0):
                report = recorder.analyze(out, video=False)
            self.assertEqual((report["frames"], report["frames_not_the_desktop"], report["unchanged_dumps"]), (5, 1, 2))
            self.assertEqual((report["gap_ms_median"], report["span_ms"]), (40, 160))
            self.assertEqual([(b["at_ms"], b["area"]) for b in report["blinks"]], [(120, [200, 80, 400, 160])])
            self.assertFalse(report["acceptance_eligible"] or report["release_proof"])
            self.assertEqual(json.loads((out / "report.json").read_text()), report)
            self.assertIn("blinks: 1", recorder.summary(report))

    def test_a_recording_is_kept_under_review_and_never_overwrites(self):
        with tempfile.TemporaryDirectory() as raw, patch.object(recorder, "ROOT", Path(raw)):
            first = recorder.fresh_out(str(Path(raw) / "out/review/take-1"))
            self.assertTrue(first.is_dir())
            for wrong in (first, Path(raw) / "elsewhere/take", Path(raw) / "out/review"):
                with self.assertRaisesRegex(recorder.RecordError, "out_must_be_new"):
                    recorder.fresh_out(str(wrong))
        with self.assertRaisesRegex(SystemExit, "2"), contextlib.redirect_stderr(io.StringIO()):
            recorder.main(["record", "--script", "s.json", "--out", "o", "--fps", "0"])

    def test_a_failed_verification_says_what_blocked_it_and_where_the_records_are(self):
        with tempfile.TemporaryDirectory() as tmp:
            area = Path(tmp)
            self.assertEqual(cycle.explain({"blocking_reason": "not_applicable"}, area), "")
            unknown = cycle.explain({
                "blocking_reason": "IMPACT_MANIFEST_STALE_PATH_ROOT",
                "completion_blocking_reason": "GATE_PLAN_INVALIDATED_GATES_NOT_EXECUTED",
                "changed_path_mapping": [
                    {"path": "kernel/src/main.rs", "blocking_reason": "not_applicable"},
                    {"path": "scripts/new_tool.py", "blocking_reason": "IMPACT_MANIFEST_STALE_PATH_ROOT"}]}, area)
            self.assertIn("blocking_reason: IMPACT_MANIFEST_STALE_PATH_ROOT", unknown)
            self.assertIn("path not accepted: scripts/new_tool.py", unknown)
            self.assertNotIn("kernel/src/main.rs", unknown)
            self.assertIn(cycle.MANIFEST, unknown)
            (area / "gate-timing-report.json").write_text(json.dumps({"measurements": [
                {"gate_id": "cargo-fmt", "command": "cargo fmt --check", "status_success": True},
                {"gate_id": "cargo-test-1", "command": "cargo test --package abi --lib", "status_success": False,
                 "execution_receipt": {"path": "out/review/x/gate-executions/cargo-test-1.json"}}]}))
            failed = cycle.explain({"blocking_reason": "not_applicable", "changed_path_mapping": []}, area)
            self.assertEqual(failed, "\n  gate failed: cargo-test-1: cargo test --package abi --lib"
                                     "\n    record: out/review/x/gate-executions/cargo-test-1.json")
            (area / "gate-timing-report.json").write_text(json.dumps({"measurements": [
                {"gate_id": "docs-doc-lint", "status_success": False,
                 "command": "cargo run --package xtask -- autogenesis host-gate --gate-id doc-lint --artifact-dir x"}]}))
            (area / "host-gates").mkdir()
            (area / "host-gates/host-gate-doc-lint.json").write_text(json.dumps(
                {"validator_error": "doc-lint failed:\ndocs/a.md:3: a raw command"}))
            self.assertTrue(cycle.explain({}, area).endswith(
                "\n    record: no record\n    doc-lint failed:\n    docs/a.md:3: a raw command"))
            (area / "gate-timing-report.json").write_text("not json")
            self.assertEqual(cycle.explain({}, area), "")

    def test_the_fixed_vm_boundary_check_runs_for_the_changes_that_call_for_it(self):
        def report(boundary_paths, changed):
            return {"gates": [{"gate_id": "cargo-fmt", "changed_paths": ["full-cycle", "kernel/src/a.rs"]},
                              {"gate_id": "boundary-policy", "changed_paths": boundary_paths}],
                    "changed_path_mapping": [{"path": path} for path in changed]}
        reason = cycle.contained_boundary_reason
        product = report(["full-cycle"], ["libraryOS/displayos/src/util/ansi.rs", "web/app.js", "docs/a.md"])
        self.assertIsNone(reason("merge", product))
        self.assertEqual(reason("exhaustive", product), "exhaustive")
        self.assertEqual(reason("merge", report(["full-cycle", "Cargo.lock"], ["Cargo.lock"])),
                         "boundary policy input changed: Cargo.lock")
        for path in ("kernel/src/main.rs", "abi/src/lib.rs"):
            self.assertEqual(reason("merge", report(["full-cycle"], ["docs/a.md", path])),
                             "kernel or ABI changed: " + path)
        for path in ("tools/mac_vz_execution_domain/containerization_controller/Package.swift",
                     "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh"):
            self.assertEqual(reason("merge", report(["full-cycle"], [path])), "boundary VM changed: " + path)
        # A name that only starts like a boundary root is not one.
        self.assertIsNone(reason("merge", report(["full-cycle"], ["kernelish/a.rs", "abix/b.rs"])))
        # Documents the impact plan routes to the boundary policy are read as
        # text: the host run covers them, alone or beside another change.
        docs = ["docs/architecture/as-is/ui_display.md", "AGENTS.md", "docs/ops/runbooks/workflow-gates.md"]
        self.assertIsNone(reason("merge", report(["full-cycle", *docs], docs)))
        self.assertEqual(reason("merge", report(["full-cycle", *docs, "Cargo.lock"], [*docs, "Cargo.lock"])),
                         "boundary policy input changed: Cargo.lock")
        self.assertEqual(reason("merge", report(["full-cycle", "docs/plans/fixture.json"],
                                                ["docs/plans/fixture.json"])),
                         "boundary policy input changed: docs/plans/fixture.json")
        self.assertEqual(reason("exhaustive", report(docs, docs)), "exhaustive")

    def test_the_contained_check_materializes_only_the_fixed_vm_inputs_a_lane_lacks(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp).resolve()
            boot = repo / "out/run/containerization-boot-input-materialization-v1"
            builder = repo / "out/run/containerization-boundary-policy-builder-input-v1"
            tool = str(repo / "out/swiftpm/containerization-controller-v1/out/Products/Debug"
                              "/kagiroi-containerization-boot-input-diagnostic")
            def scopes():
                with patch.object(cycle, "source", return_value="sha256:" + "a" * 64), \
                        patch.object(cycle, "flight") as flight, patch.object(cycle.subprocess, "run") as contained:
                    cycle.contained_boundary_check(repo)
                self.assertEqual(contained.call_args.args[0][-2:], ["check", "boundary-policy"])
                return [(call.args[0], call.args[2]) for call in flight.call_args_list]
            self.assertEqual(scopes()[2:4], [
                ("boundary-policy-boot-input", [tool, str(boot)]),
                ("boundary-policy-builder-input", [tool, "--boundary-policy-builder-input", str(builder)])])
            boot.mkdir(parents=True)
            self.assertEqual([scope for scope, _ in scopes()], [
                "boundary-policy-swift-producer", "boundary-policy-swift-tests",
                "boundary-policy-builder-input", "boundary-policy-workload-producer"])
            builder.mkdir()
            self.assertEqual([scope for scope, _ in scopes()], [
                "boundary-policy-swift-producer", "boundary-policy-swift-tests",
                "boundary-policy-workload-producer"])

            workload = repo / "out/run" / ("boundary_policy-workload-input-v1-" + "a" * 64)
            workload.mkdir()
            (workload / "producer.json").write_text("consumer will verify this")
            self.assertEqual([scope for scope, _ in scopes()],
                             ["boundary-policy-swift-producer", "boundary-policy-swift-tests"])

    def test_partial_cycle_stops_before_capture_and_preserves_evidence(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cycle, "ROOT", Path(tmp)), \
                patch.object(cycle, "source") as source, patch.object(cycle, "capture") as capture, \
                patch.object(sys, "argv", ["dev", "run", "--ensure-target"]):
            area = cycle.ROOT / "out/reactor/development-cycle-v1"
            area.mkdir(parents=True)
            reset = area / "current-cycle-reset.json"
            reset.write_text("partial")
            active = cycle.ROOT / ".git/kagiroi/build-broker/active.json"
            active.parent.mkdir(parents=True)
            active.touch()
            self.assertIsNone(cycle.interrupted_cycle(cycle.ROOT))
            active.unlink()
            previous = Path.cwd()
            try:
                with contextlib.redirect_stderr(io.StringIO()) as messages:
                    self.assertEqual(cycle.main(), 78)
                self.assertIn("PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING", messages.getvalue())
                source.assert_not_called()
                capture.assert_not_called()
                self.assertEqual(reset.read_text(), "partial")
                (area / "development-cycle.json").touch()
                self.assertIsNone(cycle.interrupted_cycle(cycle.ROOT))
            finally:
                os.chdir(previous)

    def test_source_refusal_preserves_status_and_stops_before_capture(self):
        def refused(code, reason):
            output = json.dumps({"blocking_reason": reason, "detail": "fixture-private"}).encode()
            return subprocess.CalledProcessError(code, [cycle.BROKER], output=output)

        for failure, code, hint in [
            (FileNotFoundError(), 78, cycle.INSTALL),
            (refused(78, "broker_entry_source_stale"), 78, cycle.INSTALL),
            (refused(78, "broker_entry_lock_missing"), 78, cycle.INSTALL),
            (refused(78, "native_execution_domain_required_for_secret_bearing_execution"), 78, "env -u"),
            (refused(75, "host_admission_rejected"), 75, "host_admission_rejected"),
        ]:
            with self.subTest(hint=hint, failure=failure), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                with contextlib.ExitStack() as cleanup, patch.object(cycle, "ROOT", root), \
                        patch.object(sys, "argv", ["dev", "repin"]), \
                        patch.object(cycle.subprocess, "check_output", side_effect=failure) as probe, \
                        patch.object(cycle, "capture") as capture, contextlib.redirect_stderr(io.StringIO()) as err:
                    cleanup.callback(os.chdir, Path.cwd())
                    os.chdir(root)
                    self.assertEqual(cycle.main(), code)
                    probe.assert_called_once_with(
                        [cycle.BROKER, "--print-source-generation"], cwd=None,
                        stdin=subprocess.DEVNULL, stderr=subprocess.PIPE,
                    )
                    capture.assert_not_called()
                    self.assertFalse(list(cycle.AREA.glob("metadata-*")))
                    self.assertIn(hint, err.getvalue())
                    self.assertNotIn("fixture-private", err.getvalue())
                    if hint != cycle.INSTALL:
                        self.assertNotIn(cycle.INSTALL, err.getvalue())

    def test_source_requires_a_well_formed_broker_digest(self):
        digest = "sha256:" + "a" * 64
        with patch.object(cycle.subprocess, "check_output", return_value=json.dumps({"digest": digest}).encode()):
            self.assertEqual(cycle.source(), digest)
        for raw in [b"", b"null", b"[]", b"{}", b'{"digest":123}', b'{"digest":"fixture-private"}']:
            with self.subTest(raw=raw), patch.object(cycle.subprocess, "check_output", return_value=raw):
                with self.assertRaisesRegex(ValueError, "invalid source generation") as error:
                    cycle.source()
                self.assertNotIn("fixture-private", str(error.exception))

    def test_desktop_help_lists_only_what_the_desktop_takes(self):
        def shown(action):
            with patch.object(sys, "argv", ["dev", action, "--help"]), \
                    contextlib.redirect_stdout(io.StringIO()) as out, self.assertRaises(SystemExit) as end:
                cycle.main()
            self.assertEqual(end.exception.code, 0)
            return out.getvalue()

        for option, desktop in (("--res ", True), ("--prepare-only", True), ("--base", False), ("--exhaustive", False),
                                ("--verifier-owner", False)):
            with self.subTest(option=option):
                self.assertIn(option, shown("check"))
                self.assertEqual(option in shown("desktop"), desktop)

    @patch("shutil.which", return_value="/fixture/bin/cargo")
    def test_doctor_names_what_stops_or_slows_a_check_and_changes_nothing(self, which):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            repo, ram_dir = base / "repo", base / "host-ram"
            repo.mkdir()
            def git(*args):
                return subprocess.check_output(["git", "-C", str(repo), "-c", "user.name=fixture",
                    "-c", "user.email=fixture@localhost", *args], text=True, stderr=subprocess.PIPE).strip()
            git("init", "-q", "-b", "master")
            (repo / ".gitignore").write_text("/out/\n")
            git("add", ".gitignore")
            git("commit", "-qm", "base")
            def levels(root=repo):
                # Each finding is a line in Japanese and one in English.
                found = [(level, text.split("\n")) for level, text in cycle.doctor(root, str(ram_dir))]
                self.assertEqual([lines for _, lines in found if len(lines) != 2 or not lines[1].isascii()], [])
                return [(level, re.split("[:;]", lines[1])[0]) for level, lines in found]
            # No broker, no ledger, no output: one stop, the rest diagnostics.
            found = levels()
            self.assertEqual(found[0], ("stop", "this checkout has no broker"))
            self.assertIn(("slow", "nothing is built yet, so the first check compiles everything"), found)
            self.assertIn(("info", "no record of reserved memory was read"), found)
            # A broker that starts, an output directory, a flight record and an edit.
            entry = repo / "out/broker/bin/kagiroi-broker"
            entry.parent.mkdir(parents=True)
            entry.write_text("#!/bin/sh\nexit 0\n")
            entry.chmod(0o600)
            self.assertEqual(levels()[0][0], "stop")
            entry.chmod(0o700)
            self.assertEqual(levels()[0], ("stop", "invalid source generation from broker"))
            valid = json.dumps({"digest": "sha256:" + "a" * 64})
            entry.write_text(f"#!/bin/sh\nprintf '%s' '{valid}'\n")
            (repo / "out/cargo").mkdir()
            active = repo / ".git/kagiroi/build-broker/active.json"
            active.parent.mkdir(parents=True)
            active.write_text("{}")
            (repo / "edit.txt").write_text("x")
            # The two inputs of a check that a clone does not bring, each with the command that makes it.
            for path, command in (("dist/compat/rootfs.cpio", "dev.py desktop --prepare-only"),
                                  (".git/kagiroi/host-admission.json", "dev.py setup --dev-cycle")):
                stops = [text for level, text in cycle.doctor(repo, str(ram_dir)) if level == "stop"]
                self.assertTrue(any(path in text and command in text for text in stops), stops)
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                (repo / path).write_text("{}")
                self.assertEqual(len([level for level, _ in levels() if level == "stop"]), len(stops) - 1)
            found = levels()
            self.assertNotIn("stop", [level for level, _ in found])
            for version, warn in [((3, 9), True), ((3, 11), False)]:
                with patch.object(cycle.sys, "version_info", version):
                    self.assertEqual(("slow", "the build-orchestration check needs Python 3.11 or later "
                                              "(tomllib, contextlib.chdir)") in levels(), warn)
            which.return_value = None
            self.assertIn(("stop", "cargo is not on PATH"), levels())
            which.return_value = "/fixture/bin/cargo"
            self.assertIn(("slow", "the last run left its record and its process is gone"), found)
            # The record of a live process, and of an interrupted owner.
            evidence = repo / "out/owner"
            evidence.mkdir()
            active.write_text(json.dumps({"pid": os.getpid(), "owner_evidence_root": str(evidence)}))
            self.assertIn(("slow", "another run is active in this checkout"), levels())
            self.assertTrue(any(f"プロセス {os.getpid()}）" in text for _, text in cycle.doctor(repo, str(ram_dir))))
            active.write_text(json.dumps({"pid": 4194297, "owner_evidence_root": str(evidence)}))
            (evidence / "terminal.json").write_text(json.dumps(
                {"verdict": {"blocking_reason": "broker_interrupted"}}))
            self.assertIn(("slow", "the last run was interrupted"), levels())
            (evidence / "terminal.json").write_text(json.dumps(
                {"verdict": {"blocking_reason": "broker_child_failed"}}))
            self.assertIn(("slow", "the last run ended as broker_child_failed and left its record"), levels())
            active.write_text("{}")
            self.assertIn(("slow", "uncommitted changes"), found)
            self.assertNotIn(("slow", "nothing is built yet, so the first check compiles everything"), found)
            # A broker that refuses its own start.
            entry.write_text("#!/bin/sh\nexit 78\n")
            self.assertEqual(levels()[0], ("stop", "the broker refuses to start (exit 78)"))
            unknown = cycle.doctor(repo, str(ram_dir))[0][1]
            self.assertNotIn("kagiroi_dev_cycle.py doctor", unknown)
            self.assertNotIn(cycle.INSTALL, unknown)
            # A refusal of the caller's environment names the variables (never their values)
            # instead of asking for a reinstall.
            policy = repo / "xtask/support/broker-policy.v1.json"
            policy.parent.mkdir(parents=True)
            policy.write_text(json.dumps({
                "environment": {"ambient_secret_name_patterns": ["TOKEN"],
                                "ambient_secret_scrub_exempt_internal_names": []},
                "secret_posture": {"remote_ops_inputs_revoked_before_first_helper": []}}))
            entry.write_text("#!/bin/sh\nprintf '%s' '{\"blocking_reason\":"
                             "\"native_execution_domain_required_for_secret_bearing_execution\"}'\nexit 78\n")
            with patch.dict(os.environ, {"PATH": os.environ["PATH"], "KAGIROI_DOCTOR_FIXTURE_TOKEN": "fixture-value",
                                         "OTHER_TOKEN": "fixture-value"}, clear=True):
                level, text = cycle.doctor(repo, str(ram_dir))[0]
            self.assertEqual(level, "stop")
            self.assertIn("env -u KAGIROI_DOCTOR_FIXTURE_TOKEN -u OTHER_TOKEN python3", text)
            self.assertNotIn("fixture-value", text)
            self.assertNotIn("Commit the broker sources", text)
            entry.write_text("#!/bin/sh\nexit 78\n")
            # A linked worktree is refused while the owning checkout has that record.
            (repo / "edit.txt").unlink()
            linked = base / "linked"
            git("worktree", "add", "-q", str(linked))
            self.assertIn(("stop", "this is a linked worktree and its main checkout has an unfinished run"),
                          levels(linked))
            self.assertTrue(any(str(active) in text for _, text in cycle.doctor(linked, str(ram_dir))))
            active.unlink()
            self.assertIn(("slow", "this is a linked worktree"), levels(linked))
            # A ledger whose only root has no process left.
            ram_dir.mkdir(mode=0o700)
            # No process and no session has this number.
            owner = {"checkout": str(base / "gone"), "pid": 4194297, "process_birth": "0" * 64,
                     "boot_session": "another-boot", "scope": "s", "phase": "host_gate"}
            (ram_dir / "ledger.v1.json").write_text(json.dumps({
                "schema": "kagiroi.host_ram.ledger.v4", "revision": 1,
                "policy": {"contract": "kagiroi.host_ram.policy.v3", "budget_permille": 750},
                "managed_roots": [{"grant_id": "root-1", "owner": owner, "bytes": 12 << 30, "ticket": 1,
                                   "state": {"state": "started"}, "admitted_unix_ms": 1}],
                "child_grants": [], "managed_waiters": [], "managed_history": []}))
            texts = [text for _, text in cycle.doctor(repo, str(ram_dir))]
            if sys.platform in ("darwin", "linux"):
                self.assertTrue(any("1件（12 GiB）" in text and "release-lost" in text for text in texts), texts)
            self.assertTrue(any(" 12 GiB を1件の実行が予約中" in text for text in texts), texts)
            before = sorted(str(path) for path in base.rglob("*"))
            cycle.doctor(repo, str(ram_dir))
            self.assertEqual(sorted(str(path) for path in base.rglob("*")), before)

    def test_host_setup_makes_one_policy_per_mac_and_never_replaces_a_config(self):
        import kagiroi_host_ram_release as ram
        import kagiroi_parallel_workspace as workspace
        gib = 1 << 30
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            home = base / "home"
            home.mkdir()

            def host_setup(name, memory, system="darwin"):
                repo = base / name
                if not repo.exists():
                    subprocess.run(["git", "init", "-q", repo], check=True)
                out, err = io.StringIO(), io.StringIO()
                with patch.object(cycle, "ROOT", repo), patch.dict(os.environ, {"HOME": str(home)}), \
                        patch.object(ram, "sysctl", return_value=str(memory)), \
                        patch.object(cycle.sys, "platform", system), \
                        patch.object(sys, "argv", ["dev", "host-setup"]), \
                        contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    previous = Path.cwd()
                    try:
                        code = cycle.main()
                    finally:
                        os.chdir(previous)
                return code, repo / cycle.HOST_ADMISSION_CONFIG, out.getvalue() + err.getvalue()

            # A run keeps its size on every Mac; a small one starts fewer of them.
            for memory, permille, runs in ((16, 750, 1), (18, 667, 1), (24, 500, 1), (48, 500, 2), (128, 500, 4)):
                with self.subTest(memory=memory):
                    code, config, said = host_setup(f"mac-{memory}", memory * gib)
                    self.assertEqual(code, 0, said)
                    self.assertEqual(config.stat().st_mode & 0o777, 0o600)
                    value = json.loads(config.read_text())
                    workspace.validate_portable_host_admission(value, home)
                    policy = value["policy"]
                    self.assertEqual(policy["budget_permille"], permille)
                    budget = memory * gib * permille // 1000
                    self.assertGreaterEqual(budget, runs * policy["development_cycle_bytes"])
                    self.assertEqual(min(budget // policy["development_cycle_bytes"], policy["max_root_grants"]), runs)
            # Never created by this command; the broker's first run makes it.
            self.assertFalse((home / ".kagiroi").exists())

            for memory, system, hint in ((8 * gib, "darwin", "16 GB"), (64 * gib, "linux", "macOS")):
                code, config, said = host_setup("refused", memory, system)
                self.assertEqual(code, 1)
                self.assertIn(hint, said)
                self.assertFalse(config.exists())

            # The broker refuses a run under the config where others may write its inputs.
            settings = base / "refused/.cargo/config.toml"
            settings.parent.mkdir()
            settings.touch()
            settings.chmod(0o664)
            code, config, said = host_setup("refused", 64 * gib)
            self.assertEqual((code, config.exists()), (1, False))
            self.assertIn("umask 002", said)
            settings.chmod(0o644)

            # A second run, and a config of any other content, leave the file as it is.
            code, config, said = host_setup("mac-48", 48 * gib)
            self.assertEqual(code, 0)
            self.assertIn("変更していません", said)
            config.write_text("{}")
            code, config, said = host_setup("mac-48", 48 * gib)
            self.assertEqual((code, config.read_text()), (1, "{}"))

            # The ledger of a Mac already in use decides, whatever its memory.
            shared = home / ".kagiroi/host-ram"
            shared.mkdir(parents=True)
            shared.parent.chmod(0o755)
            code, config, said = host_setup("refused", 64 * gib)
            self.assertEqual(code, 1)
            self.assertIn("chmod 700", said)
            shared.parent.chmod(0o700)
            shared.chmod(0o700)
            policy = dict(cycle.first_host_policy(64 * gib), budget_permille=700, max_root_grants=3)
            ledger = shared / "ledger.v1.json"
            ledger.write_text(json.dumps({"schema": "kagiroi.host_ram.ledger.v4", "policy": policy}))
            ledger.chmod(0o600)
            code, config, said = host_setup("second", 64 * gib)
            self.assertEqual(code, 0, said)
            self.assertEqual(json.loads(config.read_text())["policy"], policy)
            ledger.write_text("{}")
            code, config, said = host_setup("refused", 64 * gib)
            self.assertEqual(code, 1)
            self.assertFalse(config.exists())

    def test_the_first_verified_candidate_wins_and_an_outdated_plan_cannot_publish(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            master, slow, fast = (root / name for name in ("master", "slow", "fast"))
            identity = ("-c", "user.name=test", "-c", "user.email=test@example.invalid",
                        "-c", "commit.gpgsign=false")
            subprocess.run(["git", "init", "-q", "-b", "master", master], check=True)
            cycle.git(master, *identity, "commit", "--allow-empty", "-qm", "base")
            base = cycle.checked_head(master)
            for lane in (fast, slow):
                subprocess.run(["git", "clone", "-q", "--no-local", master, lane], check=True)
                cycle.git(lane, *identity, "commit", "--allow-empty", "-qm", lane.name)
            winner = cycle.checked_head(fast)

            def check(stage, observed, candidate, **kwargs):
                self.assertEqual(observed, base)
                if candidate == slow:
                    with (master / ".git/kagiroi-merge.lock").open("a") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    cycle.merge_candidate(fast, destination=master)
                return {"base": observed, "git": {"commit": cycle.checked_head(candidate)}}

            real_git = cycle.git
            published = []

            def observe(repo, *args):
                if args[0] == "merge":
                    with (master / ".git/kagiroi-merge.lock").open("a") as lock:
                        with self.assertRaises(BlockingIOError):
                            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    published.append(args)
                if "status" in args:
                    self.assertIn("--no-optional-locks", args)
                return real_git(repo, *args)

            with patch.object(cycle, "staged_check", side_effect=check), patch.object(cycle, "git", side_effect=observe):
                with self.assertRaisesRegex(ValueError, "moved"):
                    cycle.merge_candidate(slow, destination=master)
            self.assertEqual(published, [("merge", "--ff-only", winner)])
            self.assertEqual(cycle.checked_head(master), winner)
            # A plan for a different candidate cannot be applied even with a stable HEAD.
            with patch.object(cycle, "staged_check", return_value={"base": winner, "git": {"commit": base}}):
                with self.assertRaisesRegex(ValueError, "moved"):
                    cycle.merge_candidate(slow, destination=master)
            self.assertEqual(cycle.checked_head(master), winner)

    def test_local_merge_verifies_warnings_against_impact_and_executed_results(self):
        from copy import deepcopy
        contract = "kagiroi.autogenesis.dev_loop_closeout.v1"
        identity = dict(cycle_id="cycle", source_generation="gen")
        doc = dict(base="base", git={"commit":"head"})
        impact = dict(**doc, acceptance_eligible=True, classifications=[
            dict(requires_live=True, acceptance_eligible=True, scenario=name,
                 live_evidence_contract=contract, path=name) for name in ("a","b")])
        name = "live/02-b/dev-loop-closeout.json"
        files = {name:"digest"}
        requirements = [dict(scenario=k,evidence_contract=contract,changed_paths=[k]) for k in ("a","b")]
        result = dict(**requirements[1], requirement_index=1, command_result_ok=True, acceptance_eligible=True,
                      validation=dict(acceptance_eligible=True, failures=[]),
                      artifact=dict(path="out/reactor/development-cycle-v1/"+name,exists=True,digest="sha256:digest"))
        for reason, path, structural in [
            ("LIVE_VERIFICATION_PATH_MISSING", "missing", True),
            ("SELF_HOST_DEV_FOUNDER_NOT_REGISTERED", "self_host_image_cold_boot_readback_restore", False)]:
            skip = dict(scenario="a", requirement_index=0, evidence_contract=contract, acceptance_eligible=False,
                        evaluation="not_started_no_live_path" if structural else "not_started_founder_unregistered",
                        blocking_reason=reason, stopped_after_scenario=None, preselection=dict(target_started=False,
                            blocking_reason=reason, path=path, structurally_unsupported=structural))
            live = dict(**identity, schema="kagiroi.autogenesis.development_cycle_live_requirements.v1",
                        required=True, requirements=requirements, source_probe_failure=None, release_proof=False,
                        acceptance_eligible=False, required_requirement_count=2, completed_requirement_count=1,
                        results=[result], unevaluated_requirements=[skip], blocking_reason=reason)
            def verify(data):
                cycle.verified_merge_warnings(data, impact, dict(**doc, **identity), files)
            verify(live)
            for parts, value in [
                (("results",0,"command_result_ok"), False), (("results",0,"artifact","digest"), "other"),
                (("unevaluated_requirements",0,"requirement_index"),1),
                (("unevaluated_requirements",0,"evaluation"),"not_evaluated_after_stop"),
                (("unevaluated_requirements",0,"preselection","target_started"),True),
                (("requirements",1,"changed_paths"),["other"]), (("source_probe_failure",),{}),
                (("results",),[]), (("source_generation",),"stale"), (("release_proof",),True)]:
                bad = deepcopy(live)
                node = bad
                for key in parts[:-1]:
                    node = node[key]
                node[parts[-1]] = value
                with self.subTest(parts=parts), self.assertRaises(ValueError):
                    verify(bad)

    def test_merge_compares_the_selected_host_gate_across_artifact_directories(self):
        preview, run = Path("preview"), Path("run")
        def plan(area, selected):
            command = "cargo run --package xtask -- autogenesis host-gate --gate-id "
            return cycle.merge_obligations({"gates": [{
                "gate_id": "build-orchestration",
                "command": command + f"build-orchestration --artifact-dir {area}/host-gates",
                "covered_tests": [command + selected],
            }]}, area)

        test = "build-source-regular-development --artifact-dir "
        expected = plan(preview, test + "preview/host-gates")
        self.assertEqual(expected, plan(run, test + "run/host-gates"))
        self.assertNotEqual(expected, plan(run, test + "preview/host-gates"))
        self.assertNotEqual(expected, plan(run, "other --artifact-dir run/host-gates"))
        self.assertNotEqual(expected, plan(run, test + "run/host-gates --other"))

    def test_merge_plans_once_and_runs_host_and_guest_gates_in_one_cycle(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            matrix = repo / "crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json"
            matrix.parent.mkdir(parents=True)
            matrix.write_text(json.dumps({"gates":dict.fromkeys(("whole_lane_a","whole_lane_b","payload_partial","payload_once"))}))
            root = repo / "out/reactor/development-cycle-v1"
            (root / "gate-plan").mkdir(parents=True)
            (root / "live").mkdir()
            preview = {"acceptance_eligible":True, "completion_acceptance_eligible":False, "run_invalidated":{"executed":False},
                       "git":{"commit":"head"}, "source_generation":"source", "base":"base",
                       "verification_scope":{"stage":"merge"}, "live_closeout_required":True,
                       "gates":[{"gate_id":"boundary-policy","changed_paths":["kernel/a.rs"],"command":"boundary"}]}
            calls = []
            # Identical launches can cover different mandatory test selections.
            package = {"gate_id": "abi", "command": "cargo test --package abi"}
            selected = dict(package, covered_tests=["cargo test --package abi --lib"])
            self.assertNotEqual(cycle.merge_obligations({"gates": [package]}, root),
                                cycle.merge_obligations({"gates": [selected]}, root))
            preview["guest_preparations"] = []
            preview["changed_path_mapping"] = [{"path": "kernel/build.rs"}]
            def plan(scope, seconds, command, **kwargs):
                self.assertNotIn("--run-invalidated", command)
                area = repo / command[command.index("--artifact-dir")+1]
                (area / "autogenesis-gate-plan.json").write_text(json.dumps(preview))
                calls.append("plan")
            def run(command, **kwargs):
                if command[-1] in ("metadata", "check-pins"):
                    calls.append(command[-1])
                if "--merge-gates" not in command:
                    return
                self.assertIn("--ensure-target", command)
                self.assertIn("--local-merge-warnings", command)
                self.assertIn("--reserve-guest-first", command)
                run_id = command[command.index("--merge-preview") + 1]
                self.assertEqual(cycle.merge_preview(repo, run_id, "source", "base", "head"), preview)
                with self.assertRaises(ValueError):
                    cycle.merge_preview(repo, run_id, "different", "base", "head")
                calls.append("cycle")
                record = dict(cycle_id="new", git={"commit":"head"}, base="base",
                              source_generation="source", final_source_generation="source",verdict="diagnostic_only")
                (root / "development-cycle.json").write_text(json.dumps(record))
                (root / "live/development-cycle-live-requirements.json").write_text(json.dumps(
                    dict(cycle_id="new",source_generation="source",required=True,acceptance_eligible=True,
                         completed_requirement_count=1,required_requirement_count=1)))
                (root / "gate-plan/autogenesis-gate-plan.json").write_text(json.dumps(dict(
                    preview, completion_acceptance_eligible=True,run_invalidated={"all_passed":True,"completion_status":"passed"})))
            def publish(repo, generation, head, base, record):
                calls.append("published")
                sealed = root / "cycles" / record["cycle_id"]
                for name in ("development-cycle.json", "live/development-cycle-live-requirements.json", "gate-plan/autogenesis-gate-plan.json"):
                    (sealed / name).parent.mkdir(parents=True, exist_ok=True)
                    (sealed / name).write_bytes((root / name).read_bytes())
                # A later writer moving the current aliases cannot replace the sealed observation.
                (root / "live/development-cycle-live-requirements.json").write_text("{}")
                (root / "gate-plan/autogenesis-gate-plan.json").write_text("{}")
            with patch.object(cycle, "checked_head", return_value="head"), patch.object(cycle, "revision", return_value="base"), \
                 patch.object(cycle, "source", return_value="source"), patch.object(cycle, "flight", side_effect=plan), \
                 patch.object(cycle, "published_local_merge_cycle", side_effect=publish), \
                 patch.object(cycle, "contained_boundary_check", side_effect=lambda r: calls.append("fixed-vm")), \
                 patch.object(cycle.subprocess, "run", side_effect=run):
                reset = root / "current-cycle-reset.json"
                reset.write_text("partial")
                with self.assertRaisesRegex(ValueError, "PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING"):
                    cycle.staged_check("merge","base",repo,include_live=True,reserve_guest_first=True)
                self.assertEqual(calls, ["plan"])
                reset.unlink()
                calls.clear()
                cycle.staged_check("merge","base",repo,include_live=True,reserve_guest_first=True)
                self.assertEqual(calls, ["plan","check-pins","fixed-vm","cycle","published"])
                preview["changed_path_mapping"] = [{"path": "kernel/src/main.rs"}]
                calls.clear()
                # Same cycle id cannot serve as a fresh result on a retry.
                with self.assertRaisesRegex(ValueError, "fresh merge cycle"):
                    cycle.staged_check("merge","base",repo,include_live=True,reserve_guest_first=True)
                self.assertEqual(calls[:3], ["plan","metadata","fixed-vm"])

    def test_vm_queue_bounds_priority_and_reaps_crashed_waiters(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            queue = Path(tmp)
            times = [n * 10**9 for n in (60, 95, 96, 97)]
            with patch.object(slot.time, "monotonic_ns", side_effect=times):
                oldest, ordinary, fixed, last = [
                    stack.enter_context(slot.queue_ticket(queue, priority))
                    for priority in (False, False, True, False)]
            with slot.queue_guard(queue):
                dead = queue / "00000000000000000000-deadbeef"
                dead.touch(mode=0o600)
                unrelated = queue / "operator-note"
                unrelated.touch()
                self.assertEqual(slot.queued(queue, reap=False), [oldest, fixed, ordinary, last])
                self.assertTrue(dead.exists())
                self.assertEqual(slot.queued(queue), [oldest, fixed, ordinary, last])
                self.assertTrue(unrelated.exists())
                unrelated.unlink()
                self.assertFalse(dead.exists())
            stack.close()
            self.assertEqual(list(queue.iterdir()), [])

    def test_only_integration_target_layout_changes_require_an_early_pin_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            def git(*args):
                subprocess.run(["git", "-C", tmp, "-c", "user.name=fixture", "-c",
                                "user.email=fixture@localhost", *args], check=True)
            git("init", "-qb", "master")
            (repo / "Cargo.toml").touch()
            tests = repo / "tests"
            tests.mkdir()
            (tests / "known.rs").touch()
            git("add", ".")
            git("commit", "-qm", "base")
            (tests / "known.rs").write_text("changed")
            self.assertEqual(cycle.development_inputs(repo, "HEAD"), (False, False))
            (tests / "nested").mkdir()
            (tests / "nested/main.rs").touch()
            self.assertEqual(cycle.development_inputs(repo, "HEAD"), (False, True))
            (tests / "nested/main.rs").unlink()
            git("mv", "tests/known.rs", "tests/new.rs")
            self.assertEqual(cycle.development_inputs(repo, "HEAD"), (False, True))

    def test_development_controller_preserves_worker_routes_and_nul_delimited_paths(self):
        for extra, small in ((b"", True), (b"kernel/src/new file\nname.rs\0", True),
                             (b"scripts/tests/test_kagiroi_kernel_ledger.py\0", True),
                             (b"scripts/kagiroi_guest_slot.py\0", True),
                             (b"tools/kagiroi_resident_relay/relay_server.py\0", True),
                             (b"tools/external_ai_probe/probe_server.py\0", True),
                             (b"tools/kagiroi_resident_client/resident_client.py\0", True),
                             (b"scripts/wine/processprng.c\0", True),
                             (b"tools/unclassified/relay_server.py\0", False),
                             (b"scripts/tests/host_bootstrap_contract_test.py\0", False),
                             (b"scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh\0", False),
                             (b"AGENTS.md\0", False), (b"tools/mac_vz_execution_domain/containerization_controller/a.swift\0", False)):
            with self.subTest(extra=extra), patch.object(cycle.subprocess, "check_output", side_effect=[
                    b"M\0abi/src/lib.rs\0M\0xtask/support/boundary-policy/release_budgets.yaml\0", extra]):
                self.assertEqual(cycle.development_inputs(Path("/repo"), "HEAD"), (small, False))

    def test_a_repin_after_a_check_reads_the_record_the_joined_owner_published(self):
        from hashlib import sha256
        generation = "sha256:" + "a" * 64
        inventory = "kernel|new\n"
        record = {"schema": "kagiroi.cargo_pin_candidate.v1", "source_generation": generation,
                  "inventory": inventory, "cargo_metadata": sha256(inventory.encode()).hexdigest(),
                  "acceptance_eligible": False, "release_proof": False}
        # A caller that joins the completed owner of the same action gets
        # only the broker's evidence line, as the check-pins of a check did.
        joined = subprocess.CompletedProcess([], 0, stdout="evidence=/receipts/joiner.json\n")
        owner = subprocess.CompletedProcess([], 0, stdout="Running xtask\n" + json.dumps(record) + "\n")
        previous = Path.cwd()
        with tempfile.TemporaryDirectory() as tmp:
            os.chdir(tmp)
            try:
                resolved = cycle.POLICY / "kernel_cargo_resolved_authority_v2.txt"
                counts = cycle.POLICY / "kernel_linux_policy_backflow_counts.txt"
                def baseline():
                    cycle.POLICY.mkdir(parents=True, exist_ok=True)
                    resolved.write_text("kernel|old\n")
                    counts.write_text("# provenance\ncargo_metadata|old\nrow|1\n")
                baseline()
                with patch.object(cycle, "source", return_value=generation), \
                        contextlib.redirect_stdout(io.StringIO()):
                    with patch.object(cycle, "flight", return_value=joined):
                        with self.assertRaisesRegex(ValueError, "missing unique current-generation"):
                            cycle.repin(generation)
                        cycle.PIN_CANDIDATE.parent.mkdir(parents=True)
                        cycle.PIN_CANDIDATE.write_text(json.dumps(record) + "\n")
                        with self.assertRaisesRegex(ValueError, "Cargo target inventory changed"):
                            cycle.repin(generation, check_only=True)
                        cycle.repin(generation)
                        self.assertEqual(resolved.read_text(), inventory)
                        self.assertEqual(counts.read_text(),
                                         f"# provenance\ncargo_metadata|{record['cargo_metadata']}\nrow|1\n")
                        cycle.repin(generation, check_only=True)
                        # A record of another generation or with a digest that
                        # is not its inventory's is still refused.
                        for field, value in (("source_generation", "sha256:" + "b" * 64),
                                             ("cargo_metadata", "0" * 64)):
                            with self.subTest(field=field):
                                cycle.PIN_CANDIDATE.write_text(json.dumps({**record, field: value}) + "\n")
                                with self.assertRaisesRegex(ValueError, "candidate identity mismatch"):
                                    cycle.repin(generation)
                    # The owner's printed record is read first.
                    baseline()
                    with patch.object(cycle, "flight", return_value=owner):
                        cycle.repin(generation)
                    self.assertEqual(resolved.read_text(), inventory)
            finally:
                os.chdir(previous)

    def test_deferred_cycle_leaves_host_work_free_and_excludes_a_second_live_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            guest = root / "guest.lock"
            guest.touch(mode=0o600)
            worker = root / "worker.py"
            worker.write_text("""import fcntl, json, socket, sys
from pathlib import Path
slot = Path("guest.lock")
with slot.open() as check:
    fcntl.flock(check, fcntl.LOCK_EX | fcntl.LOCK_NB)
ticket = sys.argv[-1]
with socket.socket(socket.AF_UNIX) as peer, slot.open() as held:
    peer.connect("out/slot-" + ticket + "/ready")
    peer.sendall(b"L")
    assert peer.recv(1) == b"G"
    fcntl.flock(held, fcntl.LOCK_SH | fcntl.LOCK_NB)
    assert json.load(held)["ticket"] == ticket
    peer.sendall(b"R")
    assert peer.recv(1) == b"Y"
    with slot.open() as competitor:
        try:
            fcntl.flock(competitor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            pass
        else:
            raise AssertionError("another live owner entered")
""")
            with guest.open("r+") as held, patch.object(slot, "ENTRY", sys.executable), patch.object(slot, "ROOT", root):
                self.assertEqual(slot.deferred_cycle(held, root / "guest-queue", [str(worker)]), 0)
            with guest.open() as after:
                fcntl.flock(after, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_host_only_cycle_finishes_while_another_guest_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            guest = root / "guest.lock"
            guest.touch(mode=0o600)
            with guest.open() as owner, guest.open("r+") as held, patch.object(slot, "ROOT", root), patch.object(slot, "ENTRY", sys.executable):
                fcntl.flock(owner, fcntl.LOCK_EX)
                self.assertEqual(slot.deferred_cycle(held, root / "guest-queue", ["-c", "pass"]), 0)
                self.assertFalse((root / "guest-queue").exists())

    def test_busy_guest_slot_preserves_the_current_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / ".git/kagiroi"
            config.mkdir(parents=True)
            (config / "host-admission.json").write_text(json.dumps({"mode":"shared","ledger_dir":tmp}))
            lock = root / "guest.lock"
            lock.touch(mode=0o600)
            lock.write_text("current owner")
            with lock.open("r+") as owner, patch.object(slot, "ROOT", root), \
                    patch.object(sys, "argv", ["slot", "--wait-secs", "0", "--", "--scope", "test"]), \
                    patch.object(slot.subprocess, "run") as run, contextlib.redirect_stdout(io.StringIO()):
                fcntl.flock(owner, fcntl.LOCK_EX)
                self.assertEqual(slot.main(), 75)
                run.assert_not_called()
            self.assertEqual(lock.read_text(), "current owner")

    def test_lane_status_filters_committed_and_uncommitted_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            repo = root / "lane"
            repo.mkdir()
            def git(*args):
                return subprocess.check_output(["git", "-C", str(repo), "-c", "user.name=fixture",
                                                "-c", "user.email=fixture@localhost", *args]).decode().strip()
            git("init", "-q")
            (repo / "work").write_text("one")
            git("add", "work")
            git("commit", "-qm", "one")
            base = git("rev-parse", "HEAD")
            (repo / "work").write_text("two")
            git("commit", "-qam", "two")
            (repo / "new").write_text("new")
            config = repo / ".git/kagiroi"
            config.mkdir()
            (config / "parallel-workspace.json").write_text(json.dumps({"workspace":str(repo), "source_commit":base}))
            (config / "parallel-workspace-lease.json").write_text(json.dumps({"state":"active", "owner":"fixture", "lease_expires_at_unix":2**40}))
            result, = lanes.active_lanes(root, [])
            self.assertEqual(result["committed_since_creation"], ["work"])
            self.assertEqual(result["uncommitted"], ["new"])
            self.assertEqual(list(lanes.active_lanes(root, ["elsewhere"])), [])


class Workbench(unittest.TestCase):
    """The work server's start line (T0): what it starts, and what it never does."""

    def place(self, servers, name, content=b"--resident-listen", mode=0o555):
        (servers / name).mkdir(parents=True)
        path = servers / name / workbench.BINARY
        path.write_bytes(content)
        path.chmod(mode)
        return path

    def test_the_server_starts_on_this_mac_with_presence_for_every_approval(self):
        options = workbench.arguments(["--repository", "/r", "--state-dir", "/s",
                                       "--task-lanes-root", "/l", "--minutes", "30"])
        command = workbench.broker_command(options, Path("/p/codex_app_server_host"), Path("out/x"))
        split = command.index("--")
        self.assertEqual(command[:split], [
            "out/broker/bin/kagiroi-broker", "--scope", "workbench-server",
            "--execution-class", "authority-free-local-diagnostic",
            "--timeout-secs", "1900", "--artifact-dir", "out/x"])
        self.assertEqual(command[split + 1:], [
            "/p/codex_app_server_host", "--repository", "/r", "--state-dir", "/s",
            "--listen", "127.0.0.1:12081", "--resident-listen", "127.0.0.1:12082",
            "--require-presence-for-all-approvals", "--max-requests", "100000",
            "--max-wall-time-ms", "1800000", "--task-lanes-root", "/l"])
        # How many runs go side by side is the server's, unless it is named.
        self.assertNotIn("--max-parallel-runs", command)
        self.assertEqual(workbench.server_command(
            workbench.arguments(["--max-parallel-runs", "2"]), Path("/p/b"))[-2:],
            ["--max-parallel-runs", "2"])
        for refused in ("0", "-1", "all"):
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                workbench.arguments(["--max-parallel-runs", refused])
        # The outside names are only handed on; neither is there unasked.
        named = workbench.server_command(
            workbench.arguments(["--public-url", "https://k.example.net",
                                 "--relay-secret-file", "/nowhere/secret"]), Path("/p/b"))
        self.assertEqual(named[-4:], ["--resident-public-url", "https://k.example.net",
                                      "--resident-relay-secret-file", "/nowhere/secret"])
        self.assertFalse(Path("/nowhere/secret").exists())
        # Claude is off unless a key file is named; only its path is handed on.
        self.assertNotIn("--claude-api-key-file", command)
        keyed = workbench.server_command(
            workbench.arguments(["--claude-api-key-file", "/nowhere/key"]), Path("/p/b"))
        self.assertEqual(keyed[-2:], ["--claude-api-key-file", "/nowhere/key"])
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            workbench.arguments(["--claude-api-key-file", "key"])

    def test_the_placement_is_this_commits_or_the_newest_and_an_old_one_is_told(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            servers = root / "servers"
            options = workbench.arguments(["--repository", "/r"])
            with self.assertRaisesRegex(workbench.StartError, "実行ファイルがありません.*の1〜3"):
                workbench.binary(options, servers, root)
            old = self.place(servers, "a" * 40, b"an older server")
            with self.assertRaisesRegex(workbench.StartError, "古く、外部AIの入口がありません"):
                workbench.binary(options, servers, root)
            new = self.place(servers, "b" * 40)
            os.utime(old, (1, 1))
            self.assertEqual(workbench.binary(options, servers, root), new)
            with patch.object(workbench, "head", return_value="a" * 40):
                self.assertEqual(workbench.placed(servers, "a" * 40), servers / ("a" * 40))
                with self.assertRaises(workbench.StartError):
                    workbench.binary(options, servers, root)
            chosen = self.place(root / "other", "here")
            named = workbench.arguments(["--placement", str(chosen.parent)])
            self.assertEqual(workbench.binary(named, servers, root), chosen)
            self.place(root / "other", "plain", mode=0o444)
            named = workbench.arguments(["--placement", str(root / "other/plain")])
            with self.assertRaises(workbench.StartError):
                workbench.binary(named, servers, root)

    def run_with(self, tmp, server, stderr=None):
        """`start` in `tmp` with a stand-in broker that runs `server` as its child."""
        root = Path(tmp).resolve()
        broker = root / workbench.BROKER
        broker.parent.mkdir(parents=True)
        # As the broker does: the server leads a session of its own.
        broker.write_text("#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done; shift\n"
                          "\"$@\" &\nchild=$!\ntrap 'kill -TERM $child; exit 143' TERM\n"
                          "wait $child\nexit $?\n")
        broker.chmod(0o755)
        placement = root / "placement"
        self.place(root, "placement", server.encode() + b"\n# --resident-listen\n", 0o755)
        options = workbench.arguments(["--repository", "/r", "--placement", str(placement)])
        handlers = {number: signal.getsignal(number)
                    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
        try:
            code = workbench.start(options, root / "servers", root, stderr or io.StringIO())
        finally:
            for number, handler in handlers.items():
                signal.signal(number, handler)
        runs = list((root / workbench.RUNS).iterdir())
        self.assertEqual(len(runs), 1)
        return code, runs[0]

    def test_its_records_are_private_and_a_file_gets_no_code(self):
        with tempfile.TemporaryDirectory() as tmp:
            shown = io.StringIO()
            code, run = self.run_with(tmp, "#!/bin/sh\necho '{\"schema\":\"record\"}'\n",
                                      stderr=shown)
            self.assertEqual(code, 0)
            self.assertEqual(shown.getvalue(), workbench.NOT_A_TERMINAL + "\n")
            records = run / "server.jsonl"
            self.assertEqual(records.read_text(), '{"schema":"record"}\n')
            self.assertEqual(records.stat().st_mode & 0o777, 0o600)
        with tempfile.TemporaryDirectory() as tmp:
            shown = io.StringIO()
            code, run = self.run_with(tmp, "#!/bin/sh\nexit 1\n", stderr=shown)
            self.assertEqual(code, 1)
            self.assertIn(f"記録: {run.relative_to(Path(tmp).resolve())}", shown.getvalue())

    def test_an_interrupt_asks_the_server_itself_to_end_in_order(self):
        # The stand-in for the server ends in order on SIGTERM and takes a
        # moment; a broker asked instead of it would end with 143 at once.
        # Interrupt this test only after the server can handle TERM. If the
        # request never arrives, fail instead of leaving an unbounded child.
        server = ("#!/bin/sh\ntrap 'sleep 0.3; echo ended-in-order; exit 0' TERM\n"
                  f"kill -INT {os.getpid()} || exit 1\n"
                  "i=0\nwhile [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\nexit 1\n")
        with tempfile.TemporaryDirectory() as tmp:
            named = []

            def process(broker):
                # The stand-in is a shell script: `ps` names its interpreter.
                found = subprocess.run(["/usr/bin/pgrep", "-P", str(broker)],
                                       capture_output=True, text=True, check=False)
                named.extend(int(pid) for pid in found.stdout.split())
                return named[0]

            with patch.object(workbench, "server_process", process):
                code, run = self.run_with(tmp, server)
            self.assertEqual(code, 0)
            self.assertEqual((run / "server.jsonl").read_text(), "ended-in-order\n")
            self.assertEqual(len(named), 1)

    def test_a_person_is_told_once_while_the_start_waits(self):
        class Terminal(io.StringIO):
            def isatty(self):
                return True

        for running, shown in ((None, workbench.WAITING + "\n"), (77, "")):
            with tempfile.TemporaryDirectory() as tmp, \
                    patch.object(workbench, "WAITING_AFTER_S", 0.1), \
                    patch.object(workbench, "server_process", return_value=running):
                terminal = Terminal()
                code, _run = self.run_with(tmp, "#!/bin/sh\nsleep 0.4\n", stderr=terminal)
                self.assertEqual((code, terminal.getvalue()), (0, shown))

    def test_only_the_brokers_own_server_is_asked(self):
        listed = ("  10     1 /sbin/launchd\n"
                  "  77    50 /other dir/codex_app_server_host\n"
                  "  88    42 /bin/sh\n"
                  "  99    42 /placed here/codex_app_server_host\n")
        answer = subprocess.CompletedProcess([], 0, stdout=listed)
        with patch.object(workbench.subprocess, "run", return_value=answer):
            self.assertEqual(workbench.server_process(42), 99)
            self.assertIsNone(workbench.server_process(43))

if __name__ == "__main__":
    unittest.main()
