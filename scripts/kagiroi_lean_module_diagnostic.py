#!/usr/bin/env python3
"""Exact-input Lean module diagnostics. This module grants no proof authority.

The source graph is a bounded, hash-bound projection of approved local sources.
Only the pinned Lean toolchain and declared module inputs/outputs are readable
by a child. Dependency acquisition and theorem/axiom verification are separate.
"""

import argparse
import importlib.util
import itertools
import io
import json
import os
from pathlib import Path
import re
import resource
import subprocess
import sys
import tarfile
import time

sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location(
    "lean_diagnostic", Path(__file__).absolute().with_name("kagiroi_lean_diagnostic.py"))
base = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(base)

require = base.require
SCHEMA = "LeanModuleSourceManifestV1"
MAX_MANIFEST_BYTES = 16 * 1024**2
MAX_MODULES = 4096
MAX_SOURCE_BYTES = 4 * 1024**2
MAX_TOTAL_SOURCE_BYTES = 512 * 1024**2
MAX_TOTAL_OBJECT_BYTES = 6 * 1024**3
MAX_TOTAL_ATTEMPT_BYTES = 8 * 1024**3
MAX_POLICY_BYTES = 4 * 1024**2
MAX_STATIC_DATA_FILES = 32
MODULE_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_']*(?:\.[A-Za-z_][A-Za-z0-9_']*)*\Z")


def module_name(value):
    require(isinstance(value, str) and len(value) <= 256
            and MODULE_NAME.fullmatch(value) is not None, "module_name")
    return value


def module_path(name, suffix=".lean"):
    return Path(*module_name(name).split(".")).with_suffix(suffix)


def source_header(raw):
    """Read the fixed Lean 4.31 header grammar, never scan commands as imports.

    Lean.Parser.Module.Syntax admits optional module/prelude and one qualified
    identifier per [public] [meta] import [all] directive. This diagnostic
    supports ASCII module paths only; unsupported names fail closed.
    """
    text = raw.decode("utf-8")
    position = 0

    def space():
        nonlocal position
        while position < len(text):
            if text[position].isspace():
                position += 1
            elif text.startswith("--", position):
                end = text.find("\n", position + 2)
                position = len(text) if end < 0 else end + 1
            elif text.startswith("/-", position):
                position += 2
                depth = 1
                while position < len(text) and depth:
                    if text.startswith("/-", position):
                        depth += 1
                        position += 2
                    elif text.startswith("-/", position):
                        depth -= 1
                        position += 2
                    else:
                        position += 1
                require(depth == 0, "header_comment_unterminated")
            else:
                break

    def keyword(word):
        nonlocal position
        space()
        end = position + len(word)
        if text.startswith(word, position) and (
                end == len(text) or not (text[end].isalnum() or text[end] in "_'.")):
            position = end
            return True
        return False

    uses_module_system = keyword("module")
    prelude = keyword("prelude")
    imports = [] if prelude else ["Init"]
    while True:
        space()
        start = position
        public = keyword("public")
        meta = keyword("meta")
        if not keyword("import"):
            position = start
            break
        all_data = keyword("all")
        require(uses_module_system or not (public or meta or all_data), "header_module_modifier")
        require(not (public and all_data), "header_public_all")
        space()
        match = re.match(r"[A-Za-z_][A-Za-z0-9_']*(?:\.[A-Za-z_][A-Za-z0-9_']*)*", text[position:])
        require(match is not None, "header_import_name")
        name = module_name(match.group())
        position += len(name)
        require(position == len(text) or text[position].isspace()
                or text.startswith("--", position) or text.startswith("/-", position),
                "header_import_name")
        if name not in imports:
            imports.append(name)
    return {"imports": imports, "module_system": uses_module_system, "prelude": prelude}


def regular_source(repo, value, expected_sha256, lean_source=True):
    require(isinstance(value, str), "source_path")
    source = Path(value)
    require(source.is_absolute() and str(source) == os.path.normpath(str(source))
            and (source.suffix == ".lean" if lean_source else source.suffix == ".js")
            and any(source.is_relative_to(repo / relative)
                    for relative in (".agents/formal-imports-v1", "out/review")), "source_location")
    require(isinstance(expected_sha256, str)
            and re.fullmatch(r"[0-9a-f]{64}", expected_sha256) is not None, "source_digest_shape")
    raw, identity = base.read_regular(source, MAX_SOURCE_BYTES)
    require(base.digest(raw) == expected_sha256, "source_digest_mismatch")
    return source, raw, identity


def source_manifest_snapshot(repo, path, expected_sha256):
    require(path.is_absolute() and path.is_relative_to(repo / "out/review"), "manifest_location")
    raw, manifest_identity = base.read_regular(path, MAX_MANIFEST_BYTES)
    require(base.digest(raw) == expected_sha256, "manifest_digest_mismatch")
    manifest = json.loads(raw, object_pairs_hook=base.unique_object)
    require(isinstance(manifest, dict) and set(manifest) == {
        "schema", "modules", "entry_modules", "toolchain_inventory_sha256", "static_data"}, "manifest_fields")
    require(manifest["schema"] == SCHEMA, "manifest_schema")
    require(isinstance(manifest["toolchain_inventory_sha256"], str)
            and re.fullmatch(r"[0-9a-f]{64}", manifest["toolchain_inventory_sha256"]) is not None,
            "manifest_toolchain_digest")
    entries = manifest["modules"]
    require(isinstance(entries, list) and 0 < len(entries) <= MAX_MODULES, "manifest_modules")
    modules, identities, total = {}, {}, 0
    parent_identities = base.directories(path.parent)
    folded_names = set()
    module_prefixes = {}

    def record_parents(source):
        for parent, observed in base.directories(source.parent).items():
            require(parent not in parent_identities or parent_identities[parent] == observed,
                    "source_parent_drift")
            parent_identities[parent] = observed

    source_paths = set()
    for entry in entries:
        require(isinstance(entry, dict) and set(entry) == {
            "name", "source", "sha256", "bytes", "imports", "module_system", "prelude"},
            "module_fields")
        name = module_name(entry["name"])
        require(name not in modules, "module_duplicate")
        require(name.casefold() not in folded_names, "module_casefold_collision")
        folded_names.add(name.casefold())
        segments = name.split(".")
        for index in range(1, len(segments)):
            prefix = ".".join(segments[:index])
            require(prefix.casefold() not in module_prefixes
                    or module_prefixes[prefix.casefold()] == prefix, "module_directory_casefold_collision")
            module_prefixes[prefix.casefold()] = prefix
        source, content, identity = regular_source(repo, entry["source"], entry["sha256"])
        record_parents(source)
        require(source not in source_paths, "module_source_alias")
        source_paths.add(source)
        require(type(entry["bytes"]) is int and entry["bytes"] == len(content), "module_size")
        total += len(content)
        require(total <= MAX_TOTAL_SOURCE_BYTES, "source_total_size")
        header = source_header(content)
        require(type(entry["module_system"]) is bool and type(entry["prelude"]) is bool
                and all(entry[key] == value for key, value in header.items()), "module_header_mismatch")
        modules[name] = entry
        identities[name] = identity
    entry_modules = manifest["entry_modules"]
    require(isinstance(entry_modules, list) and 0 < len(entry_modules) <= 16, "entry_modules")
    require(all(module_name(name) in modules for name in entry_modules)
            and len(set(entry_modules)) == len(entry_modules), "entry_module_missing_or_duplicate")
    data = manifest["static_data"]
    require(isinstance(data, list) and len(data) <= MAX_STATIC_DATA_FILES, "static_data_entries")
    destinations, data_identities = set(), {}
    for entry in data:
        require(isinstance(entry, dict) and set(entry) == {
            "source", "sha256", "bytes", "destination", "consumers"}, "static_data_fields")
        destination = entry["destination"]
        require(isinstance(destination, str)
                and re.fullmatch(r"widget/js/[A-Za-z0-9_-]+\.js", destination) is not None,
                "static_data_destination")
        require(destination not in destinations, "static_data_duplicate_destination")
        destinations.add(destination)
        consumers = entry["consumers"]
        require(isinstance(consumers, list) and 0 < len(consumers) <= 16
                and all(module_name(name) in modules for name in consumers)
                and len(set(consumers)) == len(consumers), "static_data_consumers")
        source, content, identity = regular_source(repo, entry["source"], entry["sha256"], lean_source=False)
        record_parents(source)
        require(type(entry["bytes"]) is int and entry["bytes"] == len(content), "static_data_size")
        require(source not in source_paths, "static_data_source_alias")
        source_paths.add(source)
        total += len(content)
        require(total <= MAX_TOTAL_SOURCE_BYTES, "source_total_size")
        data_identities[destination] = identity
    snapshot = {"manifest": manifest_identity, "sources": identities, "static_data": data_identities,
                "parents": parent_identities}
    return manifest, modules, snapshot


def dependency_order(modules, entry_modules, stdlib_modules):
    """Require one closed graph; extra entries and shadowed stdlib are rejected."""
    # Lean searches the first matching package root, not each complete module
    # path. A Lean.Extra or case-insensitive init root would hide builtin files.
    stdlib_roots = {name.split(".")[0].casefold() for name in stdlib_modules}
    require(not any(name.split(".")[0].casefold() in stdlib_roots for name in modules),
            "stdlib_module_shadowed")
    visited, active, order, closure = set(), set(), [], {}

    def visit(name):
        module_name(name)
        if name in stdlib_modules:
            return set()
        require(name in modules, "module_import_missing")
        require(name not in active, "module_import_cycle")
        require(len(active) < 256, "module_import_depth")
        if name in visited:
            return closure[name] | {name}
        active.add(name)
        dependencies = set()
        for imported in modules[name]["imports"]:
            dependencies.update(visit(imported))
        active.remove(name)
        visited.add(name)
        closure[name] = dependencies
        order.append(name)
        return dependencies | {name}

    for name in entry_modules:
        visit(name)
    require(visited == set(modules), "module_outside_entry_closure")
    return order, closure


def object_family(root, name, uses_module_system):
    suffixes = (".olean", ".olean.server", ".olean.private", ".ir") if uses_module_system else (".olean",)
    return tuple(root / module_path(name, suffix) for suffix in suffixes)


def make_parents(path, boundary):
    require(path.is_relative_to(boundary), "created_directory_location")
    for parent in reversed((path, *path.parents)):
        if parent.is_relative_to(boundary) and not parent.exists():
            parent.mkdir(mode=0o700)
        if parent.is_relative_to(boundary):
            base.private_directory(parent)


def literal_filters(paths):
    return " ".join("(literal " + base.sb_literal(path) + ")" for path in sorted(paths))


def dependency_read_filters(paths):
    # Seatbelt compiles a flat union of thousands of literal paths into a
    # single data object with a 65535-byte ceiling. Split exact membership into
    # immediate parent AND an enumerated basename. Never admit a directory tree.
    if len(paths) < 1024:
        return literal_filters(paths)
    filters = []
    for parent, members in itertools.groupby(sorted(paths, key=lambda p: (p.parent, p.name)),
                                              key=lambda p: p.parent):
        files = list(members)
        # Fall back to exact literals for uncommon checkout names. Only dots
        # need escaping in this restricted alphabet, and [.] needs no SBPL escape.
        if not re.fullmatch(r"[-A-Za-z0-9_.'/ ]+", str(parent)) or len(str(parent)) > 512:
            filters.append(literal_filters(files))
            continue
        directory = "^" + str(parent).replace(".", "[.]") + "/[^/]+$"
        for offset in range(0, len(files), 8):
            group = files[offset:offset + 8]
            if not all(re.fullmatch(r"[A-Za-z0-9_'.]+", path.name) for path in group):
                filters.append(literal_filters(group))
                continue
            names = "/(" + "|".join(path.name.replace(".", "[.]") for path in group) + ")$"
            if len(names) > 768:
                filters.append(literal_filters(group))
                continue
            filters.append('(require-all (regex #"' + directory + '") (regex #"' + names + '"))')
    return " ".join(filters)


def module_policy(toolchain, source, object_root, input_objects, output_objects, child_dir, pid,
                  static_data=()):
    require(type(pid) is int and pid > 0, "child_pid")
    reads = {Path("/"), Path("/dev/null"), Path("/dev/urandom"), source, *static_data}
    writes = {*output_objects, *(Path(str(path) + ".tmp." + str(pid)) for path in output_objects)}
    metadata = {child_dir / "stdout", child_dir / "stderr", *reads, *writes}
    for path in (source, toolchain, object_root, child_dir, *input_objects, *output_objects, *static_data):
        metadata.update((path, *path.parents))
    system_roots = (Path("/System/Library"), Path("/System/Volumes/Preboot/Cryptexes/OS/System/Library"),
                    Path("/System/Volumes/Preboot/Cryptexes/OS/usr/lib"), Path("/usr/lib"))
    # Each dependency already has metadata access through its file-read* rule.
    metadata.difference_update(input_objects)
    profile = "\n".join([
        "(version 1)", "(deny default)",
        "(allow process-exec (literal " + base.sb_literal(toolchain / "bin/lean") + "))",
        '(allow sysctl-read (sysctl-name "security.mac.lockdown_mode_state") (sysctl-name "kern.bootargs"))',
        "(allow file-read* " + literal_filters(reads) + " " + dependency_read_filters(input_objects) + " "
        + " ".join("(subpath " + base.sb_literal(path) + ")" for path in (*system_roots, toolchain)) + ")",
        "(allow file-read-metadata " + literal_filters(metadata) + ")",
        "(allow file-read* file-write* " + literal_filters(writes) + ")", "",
    ])
    require(len(profile.encode()) <= MAX_POLICY_BYTES, "policy_size")
    return profile


def module_environment(toolchain, object_root, child_dir):
    return {"PATH": "/usr/bin:/bin", "HOME": "/var/empty", "LC_ALL": "C",
            "TMPDIR": str(child_dir), "LEAN_SYSROOT": str(toolchain),
            "LEAN_PATH": str(object_root), "LEAN_SRC_PATH": ""}


def lean_memory_argument(memory_mib):
    require(type(memory_mib) is int and memory_mib in (512, 1024, 2048), "lean_memory_limit")
    return "-M" + str(memory_mib)


def compile_module(toolchain, source_root, object_root, child_dir, entry, input_objects,
                   cpu_seconds, wall_seconds, output_bytes, static_data=(), memory_mib=512, setup_file=None):
    source = source_root / module_path(entry["name"])
    outputs = object_family(object_root, entry["name"], entry["module_system"])
    make_parents(outputs[0].parent, object_root)
    child_dir.mkdir(mode=0o700)
    for name in ("stdout", "stderr"):
        base.create_file(child_dir / name)
    argv = [str(toolchain / "bin/lean"), "-j1", lean_memory_argument(memory_mib), "--root=" + str(source_root),
            "-o", str(outputs[0]), str(source)]

    if setup_file is not None:
        argv.insert(1, "--setup=" + str(setup_file))

    def limits():
        profile = module_policy(toolchain, source, object_root, input_objects, outputs, child_dir,
                                os.getpid(), static_data)
        base.create_file(child_dir / "sandbox.sb", profile.encode())
        resource.setrlimit(resource.RLIMIT_CPU, (cpu_seconds, cpu_seconds))
        resource.setrlimit(resource.RLIMIT_FSIZE, (output_bytes, output_bytes))
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_NOFILE, (256, 256))

    started = time.monotonic()
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    with (child_dir / "stdout").open("wb") as stdout, (child_dir / "stderr").open("wb") as stderr:
        child = subprocess.Popen(["/usr/bin/sandbox-exec", "-f", str(child_dir / "sandbox.sb"), *argv],
                                 cwd=child_dir, env=module_environment(toolchain, object_root, child_dir),
                                 stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr,
                                 close_fds=True, preexec_fn=limits)
        reason = "exited"
        try:
            code = child.wait(timeout=wall_seconds)
        except subprocess.TimeoutExpired:
            reason = "wall_timeout"
            child.kill()
            code = child.wait()
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    if code < 0 and reason == "exited":
        reason = "signal"
    after_usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    profile = module_policy(toolchain, source, object_root, input_objects, outputs, child_dir,
                            child.pid, static_data).encode()
    require(base.read_regular(child_dir / "sandbox.sb", MAX_POLICY_BYTES)[0] == profile, "policy_drift")
    require(set(path.name for path in child_dir.iterdir()) == {"sandbox.sb", "stdout", "stderr"},
            "unexpected_child_output")
    logs = {}
    for name in ("stdout", "stderr"):
        raw, _ = base.read_regular(child_dir / name, output_bytes)
        logs[name] = {"bytes": len(raw), "sha256": base.digest(raw)}
    result = {"name": entry["name"], "child_pid": child.pid, "argv": argv,
              "exit_code": code, "termination_reason": reason,
              "elapsed_seconds": time.monotonic() - started,
              "cpu_seconds": after_usage.ru_utime + after_usage.ru_stime - usage.ru_utime - usage.ru_stime,
              "rusage_children_maxrss_before": usage.ru_maxrss,
              "rusage_children_maxrss_after": after_usage.ru_maxrss,
              "rusage_children_maxrss_scope": "cumulative_reaped_children_bytes_on_Darwin_not_per_module_bound",
              "policy_sha256": base.digest(profile), "policy_bytes": len(profile), "logs": logs, "outputs": {},
              "diagnostic_success": code == 0 and reason == "exited"}
    if result["diagnostic_success"]:
        for path in outputs:
            raw, identity = base.read_regular(path, output_bytes)
            result["outputs"][str(path.relative_to(object_root))] = {
                "bytes": len(raw), "sha256": base.digest(raw), "identity": identity}
        require(not any(Path(str(path) + ".tmp." + str(child.pid)).exists() for path in outputs),
                "temporary_object_not_retired")
    return result


def object_snapshot(root, expected, maximum):
    observed, total = {}, 0
    expected_directories = {"."} | {str(parent) for name in expected for parent in Path(name).parents}
    for parent, directories, names in os.walk(root, followlinks=False):
        require(str(Path(parent).relative_to(root)) in expected_directories, "unexpected_object_directory")
        base.private_directory(Path(parent))
        for directory in directories:
            base.private_directory(Path(parent) / directory)
        for name in names:
            path = Path(parent) / name
            relative = str(path.relative_to(root))
            require(relative in expected, "unexpected_object")
            raw, identity = base.read_regular(path, maximum)
            total += len(raw)
            require(total <= MAX_TOTAL_OBJECT_BYTES, "object_total_size")
            observed[relative] = {"bytes": len(raw), "sha256": base.digest(raw), "identity": identity}
            require(observed[relative] == expected[relative], "object_drift")
    require(observed.keys() == expected.keys(), "object_family_incomplete")
    return observed


def remember_input_parents(paths, anchors):
    for parent in {parent for path in paths for parent in path.parents}:
        observed = base.directories(parent)[str(parent)]
        if str(parent) in anchors:
            require(anchors[str(parent)] == observed, "module_input_parent_drift")
        else:
            anchors[str(parent)] = observed


def check_module_inputs(expected, anchors):
    """Cheap per-child identity fences; full stable byte reads bound the batch.

    Every file was already read and hashed into the private snapshot or sealed
    output family. Child policy cannot write those inputs. Same-euid malicious
    writers remain outside the diagnostic containment claim.
    """
    for parent in {parent for path in expected for parent in path.parents}:
        require(str(parent) in anchors
                and base.identity(parent.lstat())[:4] == anchors[str(parent)], "module_input_parent_drift")
    for path, identity in expected.items():
        require(base.identity(path.lstat()) == identity, "module_input_drift")


def check_artifact_capacity(used_bytes, family_count, output_bytes):
    # Reserve both final and temporary objects, both logs, the SBPL policy,
    # and a bounded final receipt before allowing the next child to start.
    maximum_child = (2 * family_count + 2) * output_bytes + MAX_POLICY_BYTES
    require(used_bytes + maximum_child + 32 * 1024**2 <= MAX_TOTAL_ATTEMPT_BYTES,
            "batch_artifact_capacity")


# Fixed upstream release and source graph for the finite xtask classifier.
# Ordinary module diagnostics still compile their entire declared source graph.
XTASK_RELEASE = "9091c5da4c3bd4400eaf169ae38c1ee7c6eee62f6487201ae88cc31479915df5"
XTASK_SOURCE_GRAPH = "c60030c797d443b09edbc283afb3ec77d81b88972dc41b26c6f3cdb457df2b75"
XTASK_GENERATED_CORE = "0dc0b2dc3a6a60f54c3a59d693aabdc555bddd2ddba87525e85fd0922f09566c"
XTASK_PRIMITIVES = "Aeneas.Std.Primitives"
XTASK_INTERFACE = ("Aeneas.Data.Discriminant", XTASK_PRIMITIVES)


def xtask_release_input(repo, path):
    require(path.is_absolute() and str(path) == os.path.normpath(str(path))
            and path.is_relative_to(repo / "out/review"), "xtask_backend_input_location")
    raw, identity = base.read_regular(path, 64 * 1024**2)
    require(base.digest(raw) == XTASK_RELEASE, "xtask_backend_archive_digest")
    return raw, identity


def xtask_backend_plan(manifest, modules, closure):
    require(manifest["entry_modules"] == ["CoverageAudit"]
            and modules.get("Core", {}).get("sha256") == XTASK_GENERATED_CORE
            and modules["Core"]["imports"] == ["Init", "Aeneas"]
            and modules.get("Export", {}).get("sha256") ==
            "1c60d571dc24bfb99e7cbb218d8d489919bbc871238f6db9c76248521fbea998"
            and {"Projection", "XtaskCoverage", "BackendResult"} <= closure["CoverageAudit"],
            "xtask_backend_source_context")
    upstream = {n: v["sha256"] for n, v in modules.items() if n.split(".")[0] in ("Aeneas", "AeneasMeta")}
    require(base.digest(json.dumps(upstream, sort_keys=True, separators=(",", ":")).encode()) == XTASK_SOURCE_GRAPH,
            "xtask_backend_source_graph")
    interface = set(XTASK_INTERFACE).union(*(closure[n] for n in XTASK_INTERFACE))
    require(interface <= closure["Aeneas"], "xtask_backend_interface_not_in_umbrella")
    selected = {"Core", "CoverageAudit"} | interface | closure["CoverageAudit"]
    # The primitive library and everything it imports are compiled from source.
    external = (selected & upstream.keys()) - {XTASK_PRIMITIVES} - closure[XTASK_PRIMITIVES]
    return selected, interface, external


def xtask_model_binding(repo, modules, generation):
    """Bind the actual Rust input and both existing translation receipts."""
    spec = importlib.util.spec_from_file_location("rust_translation", repo / "scripts/kagiroi_rust_lean_diagnostic.py")
    translation = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(translation)
    target = translation.XTASK_SELECTION
    core = Path(modules["Core"]["source"])
    require(core.name == "Core.lean" and core.parent.name == "generate", "xtask_model_location")
    attempt = core.parent.parent
    pipeline, _ = base.read_regular(attempt / "pipeline.json", 65536)
    extracted, _ = base.read_regular(attempt / "extract/diagnostic.json", 65536)
    generated, _ = base.read_regular(attempt / "generate/diagnostic.json", 65536)
    result = json.loads(pipeline, object_pairs_hook=base.unique_object)
    producer = json.loads(generated, object_pairs_hook=base.unique_object)
    require(result["diagnostic_success"] is True and result["source_generation"] == generation
            and result["extract_receipt_sha256"] == base.digest(extracted)
            and result["generate_receipt"] == {"path": "generate/diagnostic.json", "bytes": len(generated),
                                              "sha256": base.digest(generated)}, "xtask_model_pipeline_binding")
    source, _ = base.read_regular(repo / target.source, 65536)
    llbc, _ = base.read_regular(attempt / "extract/core.llbc", translation.MAX_OUTPUT)
    try:
        translation.validate_extraction(llbc, json.loads(extracted, object_pairs_hook=base.unique_object),
                                        source, generation, target)
    except translation.Rejected as error:
        raise base.Rejected(str(error)) from error
    require(producer["mode"] == "generate" and producer["diagnostic_success"] is True
            and producer["exit_code"] == 0 and producer["termination_reason"] == "exited"
            and producer["source"] == target.source and producer["source_sha256"] == base.digest(source)
            and producer["broker"][base.BROKER_FIELDS[1]] == generation
            and producer["outputs"]["Core.lean"]["sha256"] == XTASK_GENERATED_CORE
            and producer["outputs"]["core.llbc"]["sha256"] == base.digest(llbc), "xtask_model_generation_binding")
    for name in ("Projection", "BackendResult", "XtaskCoverage", "CoverageAudit"):
        proof = repo / "crates/autogenesis_core/tests/formal" / (name + ".lean")
        require(base.read_regular(proof, MAX_SOURCE_BYTES, hash_only=True)[0] == modules[name]["sha256"],
                "xtask_proof_source_binding")
    return {"pipeline_sha256": base.digest(pipeline), "source_sha256": base.digest(source),
            "llbc_sha256": base.digest(llbc), "generated_model_sha256": XTASK_GENERATED_CORE}


def xtask_release_objects(raw, names, modules, maximum):
    wanted = {str(f) for n in names for f in object_family(Path("."), n, modules[n]["module_system"])}
    wanted.add(str(module_path(XTASK_PRIMITIVES, ".olean")))
    objects = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r|gz") as archive:
        for member in archive:
            if not member.name.startswith("./lib/lean/"):
                continue
            name = member.name[len("./lib/lean/"):]
            if name in wanted:
                require(name not in objects and member.isfile() and 0 < member.size <= maximum,
                        "xtask_backend_archive_member")
                objects[name] = archive.extractfile(member).read(member.size)
                require(len(objects[name]) == member.size, "xtask_backend_archive_member")
    require(objects.keys() == wanted, "xtask_backend_archive_incomplete")
    return objects


def run(args):
    started = time.monotonic()
    repo = Path(__file__).absolute().parent.parent
    require(Path.cwd() == repo, "workspace_cwd")
    require(args.execution_class == base.CLASS, "execution_class")
    require(base.platform.system() == "Darwin" and base.platform.machine() == "arm64", "platform")
    broker = {key: os.environ.get(key, "") for key in base.BROKER_FIELDS}
    require(all(re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", value) for value in broker.values()),
            "broker_context_missing")
    require(1 <= args.cpu_seconds <= 60 and 1 <= args.wall_seconds <= 60
            and 60 <= args.batch_seconds <= 7200
            and 4096 <= args.output_bytes <= base.MAX_OUTPUT_BYTES, "limits")
    lean_memory_argument(args.memory_mib)
    manifest_path, inventory, attempt = Path(args.manifest), Path(args.inventory), Path(args.attempt_dir)
    require(attempt.is_absolute() and attempt.is_relative_to(repo / "out/review"), "attempt_location")
    parent_identity = base.private_directory(attempt.parent)
    require(not attempt.exists() and not attempt.is_symlink(), "attempt_not_fresh")
    manifest, modules, sources_before = source_manifest_snapshot(repo, manifest_path, args.manifest_sha256)
    require(manifest["toolchain_inventory_sha256"] == args.inventory_sha256, "manifest_toolchain_mismatch")
    require(inventory.is_absolute() and inventory.is_relative_to(repo / "out/cache/formal-tools-v1"),
            "inventory_location")
    toolchain, toolchain_before = base.toolchain_snapshot(repo, inventory, args.inventory_sha256)
    stdlib = {".".join(Path(path).relative_to("lib/lean").with_suffix("").parts)
              for path in toolchain_before["files"] if path.startswith("lib/lean/") and path.endswith(".olean")}
    archive_path = Path(args.xtask_backend_archive) if getattr(args, "xtask_backend_archive", None) else None
    roots = (["Core"] if archive_path else []) + manifest["entry_modules"]
    order, closure = dependency_order(modules, roots, stdlib)
    original_module_count = len(order)
    release_objects, external_names, interface = {}, set(), set()
    if archive_path:
        raw, archive_identity = xtask_release_input(repo, archive_path)
        selected, interface, external_names = xtask_backend_plan(manifest, modules, closure)
        model_binding = xtask_model_binding(repo, modules, broker[base.BROKER_FIELDS[1]])
        release_objects = xtask_release_objects(raw, external_names, modules, args.output_bytes)
        order = [name for name in order if name in selected]
        del raw
    attempt.mkdir(mode=0o700)
    attempt_identity = base.private_directory(attempt)
    source_root, object_root, children = (attempt / name for name in ("input", "objects", "children"))
    for path in (source_root, object_root, children):
        path.mkdir(mode=0o700)
    copied = {}
    for name in order:
        entry = modules[name]
        _, raw, identity = regular_source(repo, entry["source"], entry["sha256"])
        require(identity == sources_before["sources"][name], "source_drift")
        path = source_root / module_path(name)
        make_parents(path.parent, source_root)
        base.create_file(path, raw)
        copied[str(path.relative_to(source_root))] = {
            "bytes": len(raw), "sha256": base.digest(raw), "identity": base.identity(path.lstat())}
    for entry in manifest["static_data"]:
        _, raw, identity = regular_source(repo, entry["source"], entry["sha256"], lean_source=False)
        require(identity == sources_before["static_data"][entry["destination"]], "static_data_drift")
        path = source_root / entry["destination"]
        make_parents(path.parent, source_root)
        base.create_file(path, raw)
        copied[entry["destination"]] = {
            "bytes": len(raw), "sha256": base.digest(raw), "identity": base.identity(path.lstat())}
    setup_path = attempt / "core-setup.json"
    reference_path = attempt / "official-primitives.olean"
    fixed_files = {}
    if archive_path:
        # Lean resolves the untouched generated declarations against the two
        # actual modules of its original umbrella that supply names and attributes.
        setup = {"name": "Core", "isModule": False, "plugins": [], "dynlibs": [], "options": {}, "importArts": {},
                 "imports": [{"module": n, "isMeta": False, "importAll": False, "isExported": True}
                             for n in ("Init", *XTASK_INTERFACE)]}
        base.create_file(setup_path, (json.dumps(setup, sort_keys=True) + "\n").encode())
        base.create_file(reference_path, release_objects.pop(str(module_path(XTASK_PRIMITIVES, ".olean"))))
        fixed_files = {p: base.read_regular(p, args.output_bytes, hash_only=True) for p in (setup_path, reference_path)}
    results, objects, external_records = [], {}, {}
    used_artifact_bytes = sum(entry["bytes"] for entry in copied.values())
    used_artifact_bytes += sum(path.stat().st_size for path in fixed_files)
    parent_anchors = {}
    remember_input_parents(fixed_files, parent_anchors)
    remember_input_parents((source_root / name for name in copied), parent_anchors)
    invalidation = None
    try:
        for index, name in enumerate(order):
            remaining = args.batch_seconds - (time.monotonic() - started)
            require(remaining >= 1, "batch_deadline")
            check_artifact_capacity(used_artifact_bytes, 4 if modules[name]["module_system"] else 1,
                                    args.output_bytes)
            if name in external_names:
                members = {}
                for path in object_family(object_root, name, modules[name]["module_system"]):
                    relative = str(path.relative_to(object_root))
                    raw = release_objects[relative]
                    make_parents(path.parent, object_root)
                    base.create_file(path, raw)
                    objects[relative] = {"bytes": len(raw), "sha256": base.digest(raw),
                                         "identity": base.identity(path.lstat())}
                    members[relative] = objects[relative]["sha256"]
                    remember_input_parents([path], parent_anchors)
                    used_artifact_bytes += len(raw)
                external_records[name] = {"source_sha256": modules[name]["sha256"], "objects": members}
                require(sum(v["bytes"] for v in objects.values()) <= MAX_TOTAL_OBJECT_BYTES, "object_total_size")
                continue
            dependencies = interface if archive_path and name == "Core" else closure[name]
            input_objects = tuple(path for dependency in sorted(dependencies)
                                  for path in object_family(object_root, dependency, modules[dependency]["module_system"]))
            data_paths = tuple(source_root / entry["destination"] for entry in manifest["static_data"]
                               if name in entry["consumers"])
            checked_inputs = {source_root / module_path(name): copied[str(module_path(name))]["identity"]}
            checked_inputs.update((path, objects[str(path.relative_to(object_root))]["identity"]) for path in input_objects)
            checked_inputs.update((path, copied[str(path.relative_to(source_root))]["identity"]) for path in data_paths)
            setup_file = setup_path if archive_path and name == "Core" else None
            if setup_file:
                data_paths += (setup_file,)
                checked_inputs[setup_file] = fixed_files[setup_file][1]
            if archive_path and name == "BackendResult":
                data_paths += (reference_path,)
                checked_inputs[reference_path] = fixed_files[reference_path][1]
            if archive_path and name == "Projection":
                core_object = object_root / "Core.olean"
                data_paths += (core_object,)
                checked_inputs[core_object] = objects["Core.olean"]["identity"]
            check_module_inputs(checked_inputs, parent_anchors)
            result = compile_module(toolchain, source_root, object_root, children / str(len(results)), modules[name],
                                    input_objects, args.cpu_seconds, min(args.wall_seconds, remaining), args.output_bytes,
                                    data_paths, args.memory_mib, setup_file)
            check_module_inputs(checked_inputs, parent_anchors)
            results.append(result)
            used_artifact_bytes += result["policy_bytes"] + sum(entry["bytes"] for entry in result["logs"].values())
            used_artifact_bytes += sum(entry["bytes"] for entry in result["outputs"].values())
            print(json.dumps({"module": name, "index": index + 1, "total": len(order),
                              "diagnostic_success": result["diagnostic_success"],
                              "elapsed_seconds": result["elapsed_seconds"]}), flush=True)
            if not result["diagnostic_success"]:
                break
            objects.update(result["outputs"])
            remember_input_parents((object_root / path for path in result["outputs"]), parent_anchors)
            require(sum(entry["bytes"] for entry in objects.values()) <= MAX_TOTAL_OBJECT_BYTES, "object_total_size")
    except (base.Rejected, OSError, ValueError, subprocess.SubprocessError) as error:
        invalidation = str(error) if isinstance(error, base.Rejected) else type(error).__name__
    try:
        require(base.private_directory(attempt) == attempt_identity
                and base.private_directory(attempt.parent) == parent_identity, "attempt_parent_drift")
        require(source_manifest_snapshot(repo, manifest_path, args.manifest_sha256)[2] == sources_before, "source_drift")
        require(base.toolchain_snapshot(repo, inventory, args.inventory_sha256)[1] == toolchain_before, "toolchain_drift")
        if archive_path:
            require(xtask_model_binding(repo, modules, broker[base.BROKER_FIELDS[1]]) == model_binding,
                    "xtask_model_input_drift")
            require(base.read_regular(archive_path, 64 * 1024**2, hash_only=True) == (XTASK_RELEASE, archive_identity),
                    "xtask_backend_input_drift")
            require(all(base.read_regular(p, args.output_bytes, hash_only=True) == record
                        for p, record in fixed_files.items()), "xtask_backend_input_drift")
        object_snapshot(source_root, copied, MAX_SOURCE_BYTES)
        # A failed compiler may leave a partial output. It is preserved, and
        # cannot produce a successful closure or a reusable object inventory.
        object_snapshot(object_root, objects, args.output_bytes)
        require(all(base.identity(Path(path).lstat())[:4] == identity
                    for path, identity in parent_anchors.items()), "module_input_parent_drift")
        require(time.monotonic() - started <= args.batch_seconds, "batch_deadline")
    except (base.Rejected, OSError, ValueError) as error:
        invalidation = str(error) if isinstance(error, base.Rejected) else type(error).__name__
    success = invalidation is None and len(results) + len(external_records) == len(order) and all(row["diagnostic_success"] for row in results)
    receipt = {"schema": "LeanModuleClosureDiagnosticV1", "role": "module_compilation_diagnostic",
               "execution_class": base.CLASS, "broker": broker, "diagnostic_success": success,
               "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
               "machine_checked_proof": False, "production_source_model_correspondence": False,
               "same_euid_host_adversary_contained": False, "native_peak_rss_bounded": False,
               "manifest_sha256": args.manifest_sha256, "inventory_sha256": args.inventory_sha256,
               "import_graph_scope": "module_name_projection_of_digest_bound_sources",
               "lean_sha256": base.LEAN_SHA, "entry_modules": manifest["entry_modules"],
               "planned_modules": len(order), "module_results": results, "invalidation": invalidation,
               "elapsed_seconds": time.monotonic() - started, "objects": objects,
               "limits": {"cpu_seconds_per_module": args.cpu_seconds, "wall_seconds_per_module": args.wall_seconds,
                          "batch_seconds": args.batch_seconds, "per_file_bytes": args.output_bytes,
                          "total_object_bytes": MAX_TOTAL_OBJECT_BYTES,
                          "total_attempt_bytes": MAX_TOTAL_ATTEMPT_BYTES, "lean_memory_threshold_mib": args.memory_mib}}
    if archive_path:
        receipt.update(schema="XtaskSelectionLeanDiagnosticV1", role="xtask_selection_proof_diagnostic",
                       original_manifest_module_count=original_module_count, compiled_module_count=len(results),
                       external_tool_inputs=external_records, archive_sha256=XTASK_RELEASE, model_binding=model_binding,
                       core_setup=setup, core_setup_sha256=fixed_files[setup_path][0],
                       upstream_primitives_sha256=fixed_files[reference_path][0],
                       all_modules_compiled_from_source=False)
    base.create_file(attempt / "diagnostic.json", (json.dumps(receipt, sort_keys=True, indent=2) + "\n").encode())
    print(json.dumps({"diagnostic_success": success, "receipt": str(attempt / "diagnostic.json"),
                      "invalidation": invalidation}), flush=True)
    return 0 if success else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execution-class", required=True, choices=[base.CLASS])
    parser.add_argument("--xtask-backend-archive", help="Pinned Aeneas arm64 release for the xtask coverage proof")
    parser.add_argument("--inventory", required=True)
    parser.add_argument("--inventory-sha256", required=True)
    parser.add_argument("--manifest", required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--attempt-dir", required=True)
    parser.add_argument("--cpu-seconds", type=int, default=30)
    parser.add_argument("--wall-seconds", type=int, default=60)
    parser.add_argument("--batch-seconds", type=int, default=3600)
    parser.add_argument("--output-bytes", type=int, default=base.MAX_OUTPUT_BYTES)
    parser.add_argument("--memory-mib", type=int, choices=[512, 1024, 2048], default=512)
    try:
        return run(parser.parse_args())
    except (base.Rejected, OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        reason = str(error) if isinstance(error, base.Rejected) else type(error).__name__
        print(json.dumps({"diagnostic_success": False, "blocking_reason": reason,
                          "acceptance_eligible": False, "release_proof": False}), file=sys.stderr)
        return 78


if __name__ == "__main__":
    sys.exit(main())
