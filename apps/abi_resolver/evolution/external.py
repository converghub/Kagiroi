"""Package an external Linux program for a single offline Kagiroi execution."""

import base64
from pathlib import Path
import secrets

import bundle
import journal
from evolution import compatibility, debian, demand, experiment, pack, packages, resources, session, single
from evolution.image import (DIAGNOSTIC, check, equal, read_home, read_json, regular,
                             witness, write_json)
from evolution.transcript import Replay


def merge_sources(sources, more):
    for name, item in more.items():
        if name in sources:
            equal(sources[name]["sha256"], item["sha256"], "incompatible providers for " + name)
        else:
            sources[name] = item


def inputs(args, boot):
    check(len(args.tool) + len(args.tool_package) <= experiment.MAX_TOOLS, "too many tools")
    tools = [pack.local_program(path) for path in args.tool]
    if args.package:
        check(not (args.library or args.depot or args.deb),
              "use --package-depot for automatically resolved packages")
        program, sources, origins, details = packages.resolve(
            args.package, args.package_depot, args.member)
    else:
        check(not args.member, "--member requires --package")
        check(not args.include_data or args.tool_package,
              "--include-data requires --package or --tool-package")
        program, sources = pack.local_sources(args.program, args.library, args.depot, tools)
        origins, details = [], None
    packages_by_name = {program["command"]: details}
    for archive, member in args.tool_package:
        item, extra, used, receipt = packages.resolve(Path(archive), args.package_depot, member)
        tools.append(item)
        origins.extend(used)
        packages_by_name[item["command"]] = receipt
        merge_sources(sources, extra)
    check(len({program["command"], *(t["command"] for t in tools)}) == 1 + len(tools),
          "duplicate command")
    tools.sort(key=lambda x: x["command"])
    screen = compatibility.screen(boot, program, sources, pack.pinned, args.image, args.rootfs, tools)
    screen["package"] = details
    for command, entry in packages_by_name.items():
        if entry is None:
            continue
        if command != program["command"] and command in screen.get("tools", {}):
            screen["tools"][command]["package"] = entry
        for name in entry["unresolved"]:
            if screen["dependencies"].get(name, {}).get("location") != "rootfs":
                screen["status"] = "blocked"
                screen["issues"].append("unverified system provider " + name)
    return program, tools, sources, origins, screen


def config(args, boot, frozen, nonce):
    check(frozen["boot_image"] == boot and frozen["runtime"] == pack.implementation(),
          "frozen policy belongs to another image")
    program, tools, sources, origins, screen = inputs(args, boot)
    if args.package or tools or args.action == "compare":
        check(screen["status"] == "candidate", "prerequisites failed: " + ", ".join(
            screen["issues"] + screen["missing"]))
    data = b""
    if args.input_file:
        regular(args.input_file)
        with args.input_file.open("rb") as stream:
            data = stream.read(single.LIMIT + 1)
    case = {"command": program["command"], "sha256": program["sha256"], "args": args.arg,
            "stdin_b64": base64.b64encode(data).decode("ascii")}
    cfg = {"role": "execute", "run": nonce, "cases": [case], "policy": frozen["policy"],
           "providers": {key: src["sha256"] for key, src in sources.items()},
           "boot_image": boot, "learned": experiment.identity(frozen)}
    if tools:
        cfg["tools"] = pack.tool_table(tools)
    single.invocation(cfg)
    extra = {}
    # A manual --deb requests data from that origin only. Loading a helper
    # must not add any other data unless the caller asks for package data.
    requested = args.data_path or args.include_data
    fallback = getattr(args, "fallback", False)
    if requested or (not fallback and (args.deb or (not (args.package or args.tool_package) and args.package_depot))):
        cfg["data"], extra = debian.resolve(args.deb, args.package_depot, program, sources,
                                           args.data_path, tools=tools, origins=origins if requested else ())
    if fallback:
        cfg["fallback"] = True
    if getattr(args, "discovery", None) is not None:
        cfg["discovery"] = args.discovery
        demand.binding(cfg)
    if args.action == "compare":
        cfg["timing"] = True
    return cfg, program, tools, sources, extra, screen


def run(args, work, boot, frozen):
    verify = args.verify_only
    nonce = (read_json(work / "payload/trial.json")["run"] if verify else secrets.token_hex(32))
    cfg, program, tools, sources, extra, screen = config(args, boot, frozen, nonce)
    if not verify:
        work.mkdir(mode=0o700, parents=True)
        folder = work / "payload"
        used = pack.stage_program(folder, program, tools, sources)
        equal(used, cfg["providers"], "wrong dependency closure")
        pack.copy_scripts(folder, False)
        if extra:
            debian.stage(folder, extra)
        write_json(folder / "trial.json", cfg)
        bundle.disk(work, folder, 1000)
        write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    pack.validate(work, cfg, cfg["cases"], sources)
    if not verify:
        check(journal.MAGIC not in read_home(work), "previously used volume")
        session.run_disk(work, cfg, frozen=frozen)
    end = session.verify(work, cfg)
    equal([end[k] for k in ("generation", "machine")], [frozen["generation"], frozen["machine"]],
          "system changed after learning")
    home = read_home(work)
    events = journal.recover(home, nonce)
    io = Replay(events, cfg, home)
    if extra:
        io.expect(resources.receipt(cfg["data"], "installed"))
    timing = None
    if cfg.get("timing"):
        timing = single.timing(io.take())
    result, streams = single.receive(io)
    decision = demand.receive(io, cfg) if "discovery" in cfg else None
    if extra:
        io.expect(resources.receipt(cfg["data"], "removed"))
    io.finish(frozen["policy"])
    for name, data in streams.items():
        path = work / (name + ".bin")
        if not verify:
            with path.open("xb") as stream:
                stream.write(data)
        regular(path)
        check(path.read_bytes() == data, "changed process output")
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_execute.v2", "learned": cfg["learned"],
            "trial": io.trial, "events_sha256": experiment.identity(events),
            "run_witness": experiment.identity(end), "executable": program["sha256"],
            "providers": cfg["providers"], "result": result,
            "package_data": cfg.get("data"), "prerequisites": screen, "timing": timing,
            **({"discovery": decision} if decision is not None else {})}
