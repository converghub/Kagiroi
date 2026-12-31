"""Private companion executables use the same closure and inputs in both guests."""

from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import evolve
from evolution import closure_proof, compatibility, debian, experiment, external, pack, policy, rootfs, single
from probe import ROOT, digest
from test_compatibility import DIR, FILE, newc, program
from test_packages import elf
from test_resources import package


def executable(name, raw):
    return dict(command=name, sha256=digest(raw), raw=raw)


class Tools(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.path = Path(d.name)
        self.payload = self.path / "payload"
        self.entry = executable("main", program())
        self.helper = executable("convert", program("first.so"))
        self.pool = {k: dict(raw=v, sha256=digest(v)) for k, v in [
            ("first.so", elf("first.so", "second.so")),
            ("second.so", elf("second.so"))]}
        self.fs = rootfs.Archive(newc([("lib", DIR, b""), ("lib/ld.so", FILE, elf("ld.so"))]))

    def stage(self):
        tools = [self.helper]
        providers = pack.stage_program(self.payload, self.entry, tools, self.pool)
        case = dict(command="main", sha256=self.entry["sha256"], args=[], stdin="")
        return dict(role="execute", cases=[case], providers=providers, tools=pack.tool_table(tools))

    def test_private_directories_and_imports_are_bound_on_both_guests(self):
        cfg = self.stage()
        self.assertEqual(set(cfg["providers"]), set(self.pool))
        self.assertEqual([f.name for f in (self.payload / "bin").iterdir()], ["main"])
        for role in ("execute", "single-reference"):
            cfg["role"] = role
            depot, indexes = experiment.files(str(self.payload), cfg, self.pool)
            self.assertEqual(indexes, [{"system": [], "direct": ["first.so"],
                                        "closure": ["first.so", "second.so"]}])
            paths = depot.paths(indexes[0]["closure"])
            plan = None if role == "single-reference" else dict(policy.initial(), mode="closure")
            env = single.environment(cfg, paths, plan)
            self.assertEqual(env["PATH"], ROOT + "/tools:/usr/bin:/bin")
            self.assertEqual(env["LD_LIBRARY_PATH"], ":".join(paths))
            self.assertEqual("KAGIROI_ABI_RECIPE" in env, plan is not None)
        self.assertEqual(single.environment({}, [], None)["PATH"], "/usr/bin:/bin")

    def test_no_cohort_can_request_helpers(self):
        cfg = self.stage()
        for role in ("learn", *experiment.EVALUATIONS, "clock-sample"):
            with self.subTest(role=role), self.assertRaisesRegex(ValueError, "companion"):
                experiment.files(str(self.payload), dict(cfg, role=role))
        with self.assertRaisesRegex(ValueError, "companion"):
            experiment.files(str(self.payload), dict(cfg, cases=cfg["cases"] * 2))

    def test_reject_substitution_and_unlisted_commands(self):
        cfg = self.stage()
        folder = self.payload / "tools"
        (folder / "extra").write_bytes(self.helper["raw"])
        with self.assertRaisesRegex(ValueError, "unexpected"):
            experiment.files(str(self.payload), cfg)
        (folder / "extra").unlink()
        (folder / "convert").write_bytes(self.entry["raw"])
        with self.assertRaisesRegex(ValueError, "changed companion"):
            experiment.files(str(self.payload), cfg)
        with self.assertRaisesRegex(ValueError, "invalid companion"):
            experiment.files(str(self.payload), dict(cfg, tools={"main": self.entry["sha256"]}))

    def test_conflicting_providers_and_duplicate_names_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "incompatible providers"):
            external.merge_sources(self.pool, {"second.so": self.pool["first.so"]})
        for tools in ([self.entry], [self.helper, self.helper]):
            with self.assertRaisesRegex(ValueError, "duplicate command"):
                pack.stage_program(self.payload, self.entry, tools, self.pool)
            self.assertFalse(self.payload.exists())

    def test_dependency_proof_includes_every_companion_root(self):
        def inspect(pool, tools):
            return compatibility.inspect(self.fs, {}, "boot", self.entry, pool, pack.pinned, tools)
        result = inspect(self.pool, [self.helper])
        self.assertEqual(result["status"], "candidate")
        self.assertEqual(closure_proof.graph(result), ([0], [[1], []]))
        result["tools"]["convert"]["layout"]["needed"] = ["absent.so"]
        with self.assertRaisesRegex(ValueError, "missing provider"):
            closure_proof.graph(result)
        self.assertEqual(inspect({}, [self.helper])["missing"], ["first.so"])
        bad = executable("bad", program(stack=7))
        self.assertEqual(inspect({}, [bad])["status"], "blocked")

    def test_local_depot_expands_only_the_requested_companion_set(self):
        for obj in (self.entry, self.helper):
            (self.path / obj["command"]).write_bytes(obj["raw"])
        for name, item in self.pool.items():
            (self.path / name).write_bytes(item["raw"])
        cli = evolve.parser()
        for verb in ("inspect", "execute", "launch", "compare"):
            other = [] if verb == "inspect" else ["--learned", "history"]
            args = cli.parse_args([verb, "work", "--program", str(self.path / "main"),
                                   "--tool", str(self.path / "convert"),
                                   "--depot", str(self.path), *other])
            tools = list(map(pack.local_program, args.tool))
            _, sources = pack.local_sources(args.program, [], args.depot, tools)
            self.assertEqual(set(sources), set(self.pool))
            _, sources = pack.local_sources(args.program, [], args.depot)
            self.assertFalse(sources)


class ToolData(unittest.TestCase):
    """Pass synthetic archives through CLI parsing, ELF and data selection."""

    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.path = Path(d.name)
        self.index = {}

        def archive(name, items, depends="", arch="arm64"):
            path = self.path / (name + ".deb")
            self.index[name] = package(path, arch, items, Depends=depends)
            return path

        self.main = program()
        self.helper = program("shared.so")
        self.lib = elf("shared.so")
        self.entry = archive("entry", [("bin/start", self.main, 0o755),
                                       ("usr/share/main/input.txt", b"start", 0o644)])
        self.tools = archive("tools", [("usr/bin/one", self.helper, 0o755),
                                       ("usr/bin/two", self.helper + b"2", 0o755),
                                       ("usr/share/tools/config.dat", b"config", 0o644)],
                             "shared, extra")
        self.shared = archive("shared", [("usr/lib/shared.so", self.lib, 0o644)], "tables (= 1.0)")
        self.tables = archive("tables", [("usr/share/tables/rules.xml", b"<rules/>", 0o644)],
                              arch="all")
        self.extra = archive("extra", [("usr/lib/extra.so", elf("extra.so"), 0o644),
                                       ("usr/share/extra/unrelated.txt", b"absent", 0o644)])
        self.local = self.path / "start"
        self.local.write_bytes(self.main)
        self.archive = self.path / "rootfs"
        self.archive.write_bytes(newc([("lib", DIR, b""), ("lib/ld.so", FILE, elf("ld.so"))]))
        self.image = self.path / "image"
        self.image.write_bytes(b"header" + self.archive.read_bytes())

    def config(self, *args, verb="execute"):
        cmd = [verb, "work", "--learned", "history", "--verify-only", "--image", self.image, "--rootfs", self.archive,
               "--package-depot", self.path, *args]
        parsed = evolve.parser().parse_args(list(map(str, cmd)))
        frozen = {"boot_image": digest(self.image.read_bytes()), "runtime": digest(b"test"),
                  "policy": dict(policy.initial(), mode="closure")}
        with patch.object(pack, "implementation", return_value=frozen["runtime"]), \
             patch.object(debian, "local_index", return_value=(digest(b"index"), self.index)):
            cfg, _, _, _, data, _ = external.config(parsed, frozen["boot_image"], frozen, "nonce")
            return cfg, data

    def test_two_tools_share_archive_and_library_by_digest(self):
        copy = self.path / "copy.deb"
        copy.write_bytes(self.tools.read_bytes())
        args = ["--package", self.entry, "--tool-package", self.tools, "usr/bin/one",
                "--tool-package", copy, "usr/bin/two"]
        for verb in ("execute", "compare"):
            with self.subTest(verb=verb):
                cfg, data = self.config(*args, verb=verb)
                self.assertNotIn("data", cfg)
                self.assertFalse(data)
                cfg, data = self.config(*args, "--data-path", "tables/rules.xml", verb=verb)
                self.assertEqual(data, {"tables/rules.xml": b"<rules/>"})
                self.assertEqual(cfg["data"]["edges"], [["shared", "tables"]])
                self.assertEqual(cfg["data"]["sources"]["tools"],
                                 {"usr/bin/one": digest(self.helper), "usr/bin/two": digest(self.helper + b"2")})
                self.assertEqual(set(cfg["data"]["packages"]), {"entry", "tools", "shared", "tables"})
        cfg, data = self.config(*args, "--include-data")
        self.assertEqual(data, {"main/input.txt": b"start", "tools/config.dat": b"config",
                                "tables/rules.xml": b"<rules/>"})
        self.assertEqual(cfg["providers"], {"shared.so": digest(self.lib)})

    def test_helper_data_appears_only_after_selection_and_requires_a_new_request(self):
        from evolution import adapt, demand, shelf
        from test_demand import START, record
        supply = self.path / "supply"
        supply.mkdir()
        (supply / self.tools.name).write_bytes(self.tools.read_bytes())
        self.index["shared"]["Depends"] = "tables (>= 0.9), tables (<= 1.4)"
        boot = digest(self.image.read_bytes())
        args = evolve.parser().parse_args(list(map(str, [
            "adapt", "work", "--learned", "history", "--supply-dir", supply,
            "--package", self.entry, "--package-depot", self.path, "--image", self.image,
            "--rootfs", self.archive, "--arg=-q"])))
        name = "tables/rules.xml"
        request = record(56, 1, name.encode())
        empty = {"tools": {}, "data": {}}
        with patch.object(debian, "local_index", return_value=(digest(b"index"), self.index)):
            commands, bindings = shelf.index(args.supply_dir)
            first = adapt.arguments(args, empty, bindings, "execute")
            offered, initial, _, _ = adapt.inventory(first, boot, empty, commands)
            self.assertNotIn(name, offered["data"])
            choice = demand.choose(offered, empty, START + record(221, 2, b"one") + request)
            active = {"tools": {"one": commands["one"]}, "data": {}}
            self.assertEqual(choice["selected"], active)
            self.assertEqual(choice["unavailable"], [["data", name]])
            second = adapt.arguments(args, active, bindings, "execute")
            offered, screen, _, _ = adapt.inventory(second, boot, active, commands)
            adapt.extend_dependencies(initial["dependencies"], screen)
            self.assertIn(name, offered["data"])
            self.assertEqual(demand.choose(offered, active, START)["selected"], active)
            chosen = demand.choose(offered, active, START + request)["selected"]
            self.assertEqual(chosen, {"tools": active["tools"], "data": {name: offered["data"][name]}})
            third = adapt.arguments(args, chosen, bindings, "execute")
            frozen = {"boot_image": boot, "runtime": digest(b"test"),
                      "policy": dict(policy.initial(), mode="closure")}
            with patch.object(pack, "implementation", return_value=frozen["runtime"]):
                cfg, _, _, _, data, _ = external.config(third, boot, frozen, "nonce")
            self.assertEqual(data, {name: b"<rules/>"})
            self.assertEqual(cfg["tools"], {"one": digest(self.helper)})
            self.assertNotIn("expected", cfg["cases"][0])
            self.assertNotIn("reference", cfg)

    def test_manual_debs_can_bind_to_a_local_companion(self):
        tool, library = self.path / "one", self.path / "shared.so"
        tool.write_bytes(self.helper)
        library.write_bytes(self.lib)
        args = ["--program", self.local, "--tool", tool, "--library", library,
                "--deb", self.tools, "--deb", self.shared]
        cfg, data = self.config(*args)
        self.assertEqual(cfg["data"]["sources"]["tools"], {"usr/bin/one": digest(self.helper)})
        self.assertEqual(data, {"tools/config.dat": b"config", "tables/rules.xml": b"<rules/>"})
        with self.assertRaisesRegex(ValueError, "not bound"):
            self.config(*args, "--deb", self.extra)

    def test_manual_and_automatic_origins_require_explicit_permission(self):
        args = ["--program", self.local, "--tool-package", self.tools, "usr/bin/one"]
        cfg, data = self.config(*args, "--deb", self.entry)
        self.assertEqual(data, {"main/input.txt": b"start"})
        cfg, data = self.config(*args, "--include-data")
        self.assertEqual(data, {"tools/config.dat": b"config", "tables/rules.xml": b"<rules/>"})
        cfg, data = self.config(*args, "--deb", self.shared, "--data-path", "tables/rules.xml")
        self.assertEqual(data, {"tables/rules.xml": b"<rules/>"})
        with self.assertRaisesRegex(ValueError, "distinct pinned ARM64"):
            self.config(*args, "--deb", self.shared, "--deb", self.shared, "--include-data")
        with self.assertRaisesRegex(ValueError, "unavailable package data"):
            self.config(*args, "--data-path", "extra/unrelated.txt")
        self.tables.write_bytes(b"x" * self.tables.stat().st_size)
        with self.assertRaisesRegex(ValueError, "wrong package hash"):
            self.config(*args, "--include-data")

    def test_combined_packages_share_the_original_cap(self):
        args = ["--package", self.entry, "--tool-package", self.tools, "usr/bin/one", "--include-data"]
        with patch.object(debian, "MAX_SOURCES", 3), self.assertRaisesRegex(ValueError, "too many"):
            self.config(*args)

    def test_distinct_packages_cannot_shadow_data(self):
        other = self.path / "more.deb"
        self.index["more"] = package(other, "arm64", [
            ("usr/bin/other", self.helper + b"3", 0o755),
            ("usr/share/tools/config.dat", b"other settings", 0o644)], Depends="shared")
        args = ["--package", self.entry, "--tool-package", self.tools, "usr/bin/one",
                "--tool-package", other, "usr/bin/other"]
        with self.assertRaisesRegex(ValueError, "duplicate package data"):
            self.config(*args, "--include-data")
        cfg, data = self.config(*args, "--data-path", "tables/rules.xml")
        self.assertEqual(set(cfg["data"]["sources"]), {"entry", "tools", "more", "shared"})
        self.assertEqual(data, {"tables/rules.xml": b"<rules/>"})


if __name__ == "__main__":
    unittest.main()
