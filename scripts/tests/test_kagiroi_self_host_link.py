"""Check the guest Cargo compiler inputs and link supervisor."""
from contextlib import chdir
from pathlib import Path
import hashlib
import json
import os
import runpy
import tempfile
import tomllib
import unittest
import zipfile
from types import SimpleNamespace
from unittest.mock import patch

SUPPORT = Path(__file__).resolve().parents[2] / "xtask/support/self_host"


class GuestLinkTest(unittest.TestCase):
    def test_s3_first_workspace_probe_uses_private_cargo_settings(self):
        def local_tools(name):
            return SimpleNamespace(**runpy.run_path(str(SUPPORT / (name + ".py"))))

        tools = local_tools("s1b_guest")
        driver = local_tools("s3_guest")
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            root = Path.cwd()
            (root / "parent").write_bytes(b"KGBP0001" + b"a" * 64)
            (root / "guest-profile.json").write_text(json.dumps({
                "declared_macros": [], "target": tools.TARGET, "base_programs": [],
            }))
            paths = dict(ROOT=root / "work", INPUT=root, PARENT=root / "parent", guest_tools=local_tools)
            with patch.dict(driver.run.__globals__, paths), \
                    patch.object(driver.Build, "bootstrap_adapter"), \
                    patch.object(driver.Build, "compile_probe", autospec=True, side_effect=StopIteration) as probe, \
                    self.assertRaises(StopIteration):
                driver.run(tools)
            config = tomllib.loads((root / "work/cargo-home/config.toml").read_text())
            expected = f"{tools.SEED}/bin:{root}/work/bin"
            self.assertEqual(config["env"]["PATH"]["value"], expected)
            self.assertEqual(probe.call_args.args[0].env["PATH"], expected + ":/usr/bin")

        guest = config["profile"]["dev-fast"]
        with (SUPPORT.parents[2] / "Cargo.toml").open("rb") as f:
            desktop = tomllib.load(f)["profile"]["dev-fast"]
        # An explicit per-package setting wins over the profile default.
        self.assertEqual(guest["debug"], 0)
        for package, settings in desktop["package"].items():
            override = guest["package"].get(package, {})
            self.assertEqual(override.get("debug", settings.get("debug", guest["debug"])), 0, package)

    def test_s3_kernel_omits_dwarf_but_keeps_symbols_and_other_builds_intact(self):
        driver = runpy.run_path(str(SUPPORT / "s3_guest.py"))
        tools = SimpleNamespace(SEED="/seed", RUSTC="/seed/bin/rustc", HOST_SYSROOT="/sysroot",
                                TARGET="aarch64-unknown-none")
        build = driver["Build"](tools)
        flags = ("-Clink-arg=-Tkernel.ld", "-Cforce-frame-pointers=yes")
        for package, features, jobs in [
            ("kagiroi_kernel", driver["KERNEL_FEATURES"], 1),
            ("kagiroi_kernel", driver["KERNEL_FEATURES"], 4),
            ("displayos", ("self-host-service-trial",), 4),
        ]:
            with self.subTest(package=package, jobs=jobs), \
                    patch.object(build, "invoke_cargo", return_value=({}, 0, None)) as invoke, \
                    patch.object(build, "cargo_results", return_value={package: {}}):
                build.cargo(package, features=features, extra_flags=flags, jobs=jobs)
                args, env, _ = invoke.call_args.args
                before, after = args[:args.index("--")], args[args.index("--") + 1:]
                self.assertNotIn("RUSTFLAGS", env)
                self.assertFalse(any("strip=" in arg or "debuginfo=" in arg for arg in before))
                self.assertTrue(set(flags).issubset(after))
                debug = [arg for arg in after if "strip=" in arg or "debuginfo=" in arg]
                expected = ["-Cdebuginfo=0", "-Cstrip=debuginfo"] if package == "kagiroi_kernel" else []
                self.assertCountEqual(debug, expected)

    def test_cargo_groups_require_the_matching_manifests_and_full_order(self):
        source = runpy.run_path(str(SUPPORT / "s3_guest.py"))
        prepare = runpy.run_path(str(SUPPORT / "s3_sources.py"))["prepare"]
        def digest(data):
            return hashlib.sha256(data).hexdigest()
        def fingerprint(inventory):
            return digest(json.dumps(inventory, sort_keys=True, separators=(",", ":")).encode())
        manifest = b'patch = { path = "../s3-probes/example" }'
        files = {"Cargo.toml": manifest, "Cargo.lock": b"lock", "apps/a/Cargo.toml": b"member"}
        seed = {name: digest(data) for name, data in files.items()}
        installed = {**seed, "Cargo.toml": digest(b'patch = { path = "/opt/kagiroi/s3-probes/example" }')}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("Cargo.toml", "Cargo.lock"):
                (root / name).write_bytes(files[name])
            (root / "guest-source-files.json").write_text(json.dumps(seed))
            with zipfile.ZipFile(root / "sources.zip", "x") as archive:
                archive.writestr("apps/a/Cargo.toml", files["apps/a/Cargo.toml"])
            inputs = prepare(root, root / "checkout")
        self.assertEqual(inputs, installed)
        plan = {"manifests_sha256": fingerprint(seed), "effective_manifests_sha256": fingerprint(installed),
                "groups": [["a", "b"], ["c", "d"]]}
        profile = {"base_programs": ["a", "b", "special", "c", "d"], "cargo_groups": plan}
        sealed = seed["Cargo.toml"]
        self.assertEqual(source["base_builds"](profile, inputs, sealed), [["a", "b"], ["special"], ["c", "d"]])
        for candidate, inventory, original in [
            (profile, inputs, "changed"), (profile, seed, sealed),
            (profile, {**inputs, "Cargo.lock": "changed"}, sealed),
            (profile, {**inputs, "apps/a/Cargo.toml": "changed"}, sealed),
            ({**profile, "base_programs": ["a", "b", "d", "c"]}, inputs, sealed),
        ]:
            self.assertEqual(source["base_builds"](candidate, inventory, original),
                             [[n] for n in candidate["base_programs"]])

    def test_shipped_cargo_groups_match_the_actual_guest_manifests(self):
        root = SUPPORT.parents[2]
        inputs = runpy.run_path(str(root / "scripts/kagiroi_self_host_kernel_inputs.py"))
        project = inputs["KernelProject"]()

        def digest(data):
            return hashlib.sha256(data).hexdigest()

        manifests = {
            str(path): digest((root / path).read_bytes())
            for path in inputs["source_paths"](root, project.members) if path.name == "Cargo.toml"
        }
        seed = project.manifest()
        manifests["Cargo.lock"] = digest((root / project.lock).read_bytes())
        manifests["Cargo.toml"] = digest(seed.replace(b'path = "../s3-', b'path = "/opt/kagiroi/s3-'))
        plan = json.loads((root / project.cargo_groups).read_bytes())

        def fingerprint(inventory):
            return digest(json.dumps(inventory, sort_keys=True, separators=(",", ":")).encode())

        current = {"manifests_sha256": fingerprint({**manifests, "Cargo.toml": digest(seed)}),
                   "effective_manifests_sha256": fingerprint(manifests)}
        self.assertEqual(current, {key: plan[key] for key in current},
                         f"the guest's Cargo manifests changed: write the first values into {project.cargo_groups} "
                         "and add its old manifests_sha256 to previous_linux_libos_manifests_sha256")
        profile = {"base_programs": project.base, "cargo_groups": plan}
        driver = runpy.run_path(str(SUPPORT / "s3_guest.py"))
        build_groups = driver["base_builds"]
        batches = build_groups(profile, manifests, digest(seed))
        self.assertEqual([batch for batch in batches if len(batch) > 1], plan["groups"])
        self.assertEqual([name for batch in batches for name in batch], project.base)
        inputs_with_pair = {**manifests, "libraryOS/orchestratoros/src/recovery_main.rs": "source"}
        self.assertEqual(build_groups(profile, inputs_with_pair, digest(seed)), [project.base])
        self.assertEqual(plan["base_group"]["programs"], project.base)
        self.assertEqual(plan["base_group"]["jobs"], 4)
        single = build_groups(profile, inputs_with_pair, "changed")
        self.assertEqual(single, [[name] for name in project.base])
        # Check each installed manifest independently while keeping the seed
        # and recovery entry point intact. A saved build may be read from
        # history, but its digests cannot authorize a new updater batch.
        self.assertNotIn(plan["manifests_sha256"], plan["previous_linux_libos_manifests_sha256"])
        for path, original in manifests.items():
            with self.subTest(changed_manifest=path):
                changed = {**inputs_with_pair, path: digest(original.encode())}
                self.assertEqual(build_groups(profile, changed, digest(seed)), single)
        for groups, shared, tag, steps in [
            ([project.base], True, b"K237IMB9", 31),
            (batches, True, b"K237IMB8", 36),
            (batches, False, b"K237IMB5", 36),
            (single, True, b"K237IMB6", 45),
            (single, False, b"K237IMB4", 45),
        ]:
            self.assertEqual(driver["image_format"](groups, shared, steps), tag)
            with self.assertRaises(ValueError):
                driver["image_format"](groups, shared, steps + 1)
        with self.assertRaises(ValueError):
            driver["image_format"]([project.base + ["unknown"]], True, 32)

    def test_local_edit_only_rebuilds_diagnostics_and_checks_every_retained_pair(self):
        driver = runpy.run_path(str(SUPPORT / "s3_guest.py"))
        build_type = driver["Build"]
        names = json.loads((SUPPORT / "s3_cargo_groups.json").read_bytes())["base_group"]["programs"]
        self.assertEqual(driver["image_format"]([names], True, 33, edit=True), b"K237IMC9")
        with self.assertRaises(ValueError):
            driver["image_format"]([names], True, 31, edit=True)
        with self.assertRaises(ValueError):
            driver["image_format"]([names], True, 33)
        digest = lambda data: hashlib.sha256(data).hexdigest()
        for changed in [None, "elf", "kex", "stale"]:
            with self.subTest(changed=changed), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                paths = [root / name for name in names]
                units = []
                packages = [{} for _ in range(7)]
                args = ["build", "--locked", "--offline", "--package", "ioos"]
                for path in paths:
                    args.extend(["--package",path.name,"--bin",path.name])
                    path.write_bytes(b"elf-" + path.name.encode())
                    units.append(dict(program=path.name, package_id=path.name, features=[], target="bare",
                                      sha256=digest(path.read_bytes())))
                    out = root / (path.name + (".before" if path.name == "diagnosticsos" else "") + ".kex")
                    out.write_bytes(b"kex-" + path.name.encode())
                    packages.append(dict(output=out.name, sha256=digest(out.read_bytes())))
                service = paths[-1]
                calls = []
                def invoke(argv, env, jobs):
                    self.assertEqual(jobs, 4)
                    self.assertEqual(env["KAGIROI_BUILD_ID"], digest(b"edit"))
                    self.assertEqual([argv[i+1] for i,x in enumerate(argv) if x=="--bin"], ["diagnosticsos"])
                    self.assertEqual([argv[i+1] for i,x in enumerate(argv) if x=="--package"], ["ioos", *names])
                    calls.append("cargo")
                    if changed != "stale":
                        service.write_bytes(b"new elf")
                    return {"stage":23,"edited_library":"diagnosticsos"}, 0, "messages"
                def pack(path, expected_elf):
                    self.assertEqual(path, service)
                    self.assertEqual(expected_elf, digest(path.read_bytes()))
                    calls.append("pack")
                    packages.append({"sha256":digest(b"new kex")})
                    if changed == "elf":
                        paths[0].write_bytes(b"wrong")
                    if changed == "kex":
                        (root / "networkos.kex").write_bytes(b"wrong")
                read = lambda p: hashlib.sha256(p.read_bytes()).digest()
                build = SimpleNamespace(steps=packages, tools=SimpleNamespace(TARGET="bare"),
                    invoke_cargo=invoke, hash_elf=read, hash_artifact=read, pack=pack,
                    cargo_results=lambda *a: {"diagnosticsos":dict(units[-1],sha256=digest(service.read_bytes()))})
                def apply():
                    shared = {}
                    build_type.edit_service(build, args, shared, paths, units,
                                            lambda: ({"source_sha256":digest(b"edit")}, "tree"))
                    self.assertNotIn("KAGIROI_BUILD_ID", shared)
                    self.assertEqual(packages[22]["edit_build_id"], digest(b"edit"))
                with patch.dict(build_type.edit_service.__globals__, KEX=root):
                    if changed:
                        with self.assertRaisesRegex(ValueError, "retained product changed|did not replace"):
                            apply()
                    else:
                        apply()
                        self.assertEqual(calls, ["cargo","pack"])
                        self.assertEqual([v[0] for v in packages[22]["retained_products"]], names[:-1])

    def test_service_edit_returns_only_the_verified_pair_and_journal(self):
        import struct
        publish = runpy.run_path(str(SUPPORT / "s3_guest.py"))["publish_service_edit"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            elf = root / "bare/dev-fast/diagnosticsos"
            elf.parent.mkdir(parents=True)
            elf.write_bytes(b"e" * 70)
            kex = root / "diagnosticsos.kex"
            kex.write_bytes(b"k" * 64)
            parent = b"KGBP0002" + bytes([4])*32 + b"a"*32 + bytes([6])
            identity = root / "parent"
            identity.write_bytes(parent)
            published = root / "result"
            out = []
            tools = SimpleNamespace(TARGET="bare", assert_no_children=lambda: None,
                                    fresh=lambda p,b: Path(p).write_bytes(b), write_record=out.append)
            sha = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
            steps = [{"kex_hex":"unneeded","probe_elf_hex":"unneeded"}] + [{} for _ in range(21)]
            steps.extend([dict(program="diagnosticsos", sha256=sha(elf), pid=121),
                          dict(output=kex.name, sha256=sha(kex), pid=122)])
            build = SimpleNamespace(steps=steps, tools=tools)
            with patch.dict(publish.__globals__, ROOT=root, TARGET=root, KEX=root, CANDIDATE=published):
                kex.write_bytes(b"z" * 64)
                with self.assertRaisesRegex(ValueError, "changed"):
                    publish(build, parent, identity)
                kex.write_bytes(b"k" * 64)
                with self.assertRaisesRegex(ValueError, "invalid service"):
                    publish(build, parent[:-1], identity)
                self.assertFalse(published.exists())
                publish(build, parent, identity)
                with self.assertRaisesRegex(ValueError, "invalid service"):
                    publish(build, parent, identity)
            data = published.read_bytes()
            journal = data[20+134:]
            self.assertEqual(data[:20], struct.pack("<8s3I", b"K501SVC1",70,64,len(journal)))
            self.assertEqual(data[20:20+134], elf.read_bytes() + kex.read_bytes())
            self.assertEqual(json.loads(journal), [{}]*22 + steps[-2:])
            self.assertEqual(out, [struct.pack("<8s4IQ", b"K501SVC1",os.getpid(),121,122,24,len(data))
                                   + b"".join(hashlib.sha256(v).digest() for v in
                                              (elf.read_bytes(), kex.read_bytes(), journal, data))
                                   + parent[8:72]])

    def test_standalone_service_binds_the_compiler_output_before_packing(self):
        build_type = runpy.run_path(str(SUPPORT / "s3_guest.py"))["Build"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            program = root / "displayos"
            program.write_bytes(b"original")
            digest = hashlib.sha256(program.read_bytes()).hexdigest()
            build = SimpleNamespace(steps=[{"program":"displayos", "sha256":digest}], packer="packer",
                                    packer_review=None,
                                    hash_artifact=lambda p: hashlib.sha256(p.read_bytes()).digest())
            def pack(tool, args, out):
                self.assertEqual(args, [program, out, 256])
                build.steps.append({"output":out.name})
            build.command = pack
            with patch.dict(build_type.pack.__globals__, KEX=root):
                build_type.pack(build, program)
                self.assertEqual(build.steps[-1].get("input_elf_sha256"), digest)
                self.assertNotIn("packer_measure", build.steps[-1])
                build.steps.pop()
                program.write_bytes(b"modified")
                with self.assertRaisesRegex(ValueError, "changed before packing"):
                    build_type.pack(build, program)
                self.assertEqual(len(build.steps), 1)
                build.steps[-1]["program"] = "other"
                with self.assertRaisesRegex(ValueError, "wrong Cargo producer"):
                    build_type.pack(build, program)

    def test_grouped_linux_libos_artifact_is_bound_to_the_ioos_copy(self):
        build_type = runpy.run_path(str(SUPPORT / "s3_guest.py"))["Build"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            triple = "aarch64-unknown-none"
            target = root / "target"
            profile = target / triple / "dev-fast"
            slot = "linux_libos-1a3b54d2c8eaeeb2"
            dep = profile / "deps/artifact" / slot / "bin" / slot
            copy = profile / "build/ioos-c8ca81fd39382e11/out/linux_libos.bin"
            for path in (dep, copy):
                path.parent.mkdir(parents=True)
                path.write_bytes(b"\x7fELF-libos")
            packages = f"path+file://{root}/libraryOS/"
            artifact = dict(reason="compiler-artifact", package_id=packages+"linux_libos#0.0.4",
                            target={"kind":["bin"],"name":"linux_libos"}, fresh=False,
                            executable=str(dep), filenames=[str(dep)], features=[])
            script = dict(reason="build-script-executed", package_id=packages+"ioos#0.0.4",
                          out_dir=str(copy.parent))
            consumer = dict(reason="compiler-artifact", package_id=script["package_id"],
                            target={"kind":["lib"],"name":"ioos"}, features=["default","linux-libos"],
                            filenames=["libioos.rlib"], fresh=False)
            outputs = {str(profile/name):name for name in ("first","second")}
            programs = []
            for path, name in outputs.items():
                Path(path).write_bytes(b"\x7fELF"+name.encode())
                programs.append(dict(reason="compiler-artifact", package_id=name,
                                    target={"name":name,"kind":["bin"]}, executable=path, fresh=False, features=[]))
            events = root / "cargo.out"
            tools = SimpleNamespace(SEED="/seed", RUSTC="/seed/bin/rustc", HOST_SYSROOT="/sysroot",
                                    TARGET=triple, assert_no_children=lambda: None)
            with patch.dict(build_type.cargo_results.__globals__, CHECKOUT=root, TARGET=target):
                build = build_type(tools, lambda p: hashlib.sha256(p.read_bytes()).digest())
                build.share_linux_graph = True
                def verify(rows, version="0.0.4"):
                    step = {"pid":41}
                    events.write_text("".join(json.dumps(row)+"\n" for row in
                                      [*rows, *programs, {"reason":"build-finished","success":True}]))
                    result = build.cargo_results(step, 0, events, outputs, triple,
                                                 linux_dependency_version=version)
                    self.assertEqual(set(result), {"first","second"})
                    return step["linux_libos_dependency"]
                rows = [artifact, script, consumer]
                record = verify(rows)
                self.assertEqual(record["sha256"], hashlib.sha256(copy.read_bytes()).hexdigest())
                self.assertEqual(record["sha256"], record["ioos_copy_sha256"])
                for invalid in [rows[1:], rows[:2], [artifact,consumer], [*rows,artifact],
                                [*rows,script], [*rows,consumer],
                                [dict(artifact,fresh=True),script,consumer],
                                [dict(artifact,package_id="wrong"),script,consumer],
                                [dict(artifact,filenames=["other"]),script,consumer],
                                [dict(artifact,executable=str(copy),filenames=[str(copy)]),script,consumer],
                                [artifact,dict(script,out_dir=str(root)),consumer],
                                [artifact,script,dict(consumer,features=["default"])]]:
                    with self.assertRaises(ValueError):
                        verify(invalid)
                with self.assertRaises(ValueError):
                    verify(rows, None)
                copy.write_bytes(b"\x7fELF-other")
                with self.assertRaises(ValueError):
                    verify(rows)

    def test_cargo_batch_uses_one_real_child_and_binds_each_fresh_elf(self):
        build_type = runpy.run_path(str(SUPPORT / "s3_guest.py"))["Build"]
        triple = "aarch64-unknown-none"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "target"
            output = target / triple / "dev-fast"
            output.mkdir(parents=True)
            plan = {"features": {}, "package_version": "0.0.4", "manifests_sha256": "a"*64}
            calls = []
            def invoke(stage, executable, args, env, *, owned_fds=None):
                calls.append((stage, executable, args))
                self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
                self.assertEqual(env["STORAGEOS_FEATURES"], "self-host-image-volume")
                self.assertEqual(env["HELLO_WORLD_FEATURES"], "self-host-s3-probe")
                if owned_fds is not None:
                    pipes = (*os.pipe(), *os.pipe())
                    owned_fds.extend(pipes)
                    for fd in pipes:
                        os.close(fd)
                rows = []
                for name in ["second", "first"]:
                    path = output / name
                    path.write_bytes(b"\x7fELF"+name.encode())
                    rows.append(dict(reason="compiler-artifact", target={"name": name, "kind": ["bin"]},
                                     executable=str(path), fresh=False, features=[],
                                     package_id=f"path+file://{root}/apps/{name}#0.0.4"))
                events.write_text("".join(json.dumps(row)+"\n" for row in [*rows, {"reason":"build-finished","success":True}]))
                return 41, 0, events
            events = root / "cargo.out"
            tools = SimpleNamespace(TARGET=triple, SEED="/seed", RUSTC="/seed/bin/rustc", HOST_SYSROOT="/sysroot", CARGO="/cargo",
                                    invoke=invoke, assert_no_children=lambda: None)
            with patch.dict(build_type.invoke.__globals__, CHECKOUT=root, TARGET=target):
                hash_output = runpy.run_path(str(SUPPORT / "s3_image.py"))["digest_artifact"]
                build = build_type(tools, hash_output,
                                   hash_elf=lambda path: hash_output(path, require_elf=True))
                packed = []
                build.pack = lambda p,expected_elf: packed.append((p.name,expected_elf))
                build.cargo_batch(["first", "second"], plan)
                self.assertEqual([(c[0],c[1]) for c in calls], [(1,"/cargo")])
                self.assertIn("--locked", calls[0][2])
                self.assertIn("-Zbindeps", calls[0][2])
                self.assertIn('target.aarch64-unknown-none.rustflags=["-Clto=off"]', calls[0][2])
                args = calls[0][2]
                self.assertEqual([args[i+1] for i, arg in enumerate(args) if arg == "--package"],
                                 ["ioos", "first", "second"])
                self.assertEqual([args[i+1] for i, arg in enumerate(args) if arg == "--bin"], ["first", "second"])
                self.assertNotIn("--bins", args)
                self.assertEqual(len(build.steps), 1)
                self.assertEqual(build.steps[0]["pid"], 41)
                self.assertEqual([a["program"] for a in build.steps[0]["artifacts"]], ["first","second"])
                self.assertEqual(packed, [(name, hashlib.sha256((output/name).read_bytes()).hexdigest()) for name in ("first","second")])
                original = [json.loads(l) for l in events.read_text().splitlines()]
                files = {str(output/name): name for name in ("first","second")}
                for rows in [original[1:], [*original[:1],*original],
                             [dict(original[0],fresh=True),*original[1:]],
                             [dict(original[0],executable=str(output/"extra")),*original[1:]]]:
                    events.write_text("".join(json.dumps(row)+"\n" for row in rows))
                    with self.assertRaises(ValueError):
                        build.cargo_results({"pid":41}, 0, events, files, triple)

                self.assertEqual(calls[0][2][calls[0][2].index("-j")+1], "1")
                build.cargo_batch(["first", "second"], {**plan, "jobs": 2})
                self.assertEqual(calls[-1][2][calls[-1][2].index("-j")+1], "2")
                self.assertEqual((build.steps[-1]["jobs"], build.steps[-1]["closed_fds"]), (2, 4))
                for invalid in (0, 3, True, "2"):
                    with self.assertRaises(ValueError):
                        build.cargo_batch(["first", "second"], {**plan, "jobs": invalid})
                self.assertEqual(len(calls), 2)

    def test_cargo_failure_keeps_the_adjacent_compiler_adapter_error(self):
        detail = runpy.run_path(str(SUPPORT / "s3_guest.py"))["cargo_stderr_detail"]
        refusal = "guest compiler input: Cargo binary output already exists"
        unit = "error: could not compile `generic-array` (build script)"
        cause = "  process didn't exit successfully: `rustc build.rs` (exit status: 1)"
        launch = "guest compiler exec pid=458764: Device or resource busy (os error 16)"
        self.assertEqual(detail([launch, unit, "", "Caused by:", cause], b""),
                         (unit + " | " + launch).encode())
        self.assertEqual(detail([refusal, unit, "", "Caused by:", cause], b""),
                         (unit + " | " + refusal).encode())
        self.assertEqual(detail([refusal, "   Compiling another", unit, cause], b""),
                         (unit + " | child exit status 1").encode())


if __name__ == "__main__":
    unittest.main()
