"""Confirm loader prerequisites against the measured Kagiroi image."""

from elf import dynamic
from evolution import elf_layout, rootfs
from evolution.image import DIAGNOSTIC, check
from probe import digest

SYSTEM = ("/lib/aarch64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/lib", "/usr/lib")


def dependencies(fs, names, providers, read):
    """A proposed closure. Runtime selection may also depend on symbol versions and rpaths."""
    queue = list(names)
    found, absent = {}, set()
    for name in queue:
        if name in found or name in absent:
            continue
        if name in providers:
            source = providers[name]
            raw = read(source)
            check(digest(raw) == source["sha256"], "changed dependency")
            evidence = {"location": "pool"}
        else:
            candidates = {}
            for directory in SYSTEM:
                path = directory + "/" + name
                hit = fs.lookup(path)
                if hit:
                    key, _, body = hit
                    candidates.setdefault(digest(body), (key, body))
            if not candidates:
                absent.add(name)
                continue
            check(len(candidates) == 1, "multiple distinct system providers for " + name)
            path, raw = next(iter(candidates.values()))
            evidence = {"location": "rootfs", "path": path}
        actual, imports = dynamic(raw)
        check(actual == name, "mismatched SONAME for " + name)
        found[name] = {**evidence, "sha256": digest(raw), "needed": list(imports)}
        queue.extend(imports)
    return found, sorted(absent)


def _executable(fs, program, read, target, issues):
    raw = read(program)
    check(digest(raw) == program["sha256"], "changed program")
    main = target["layout"] = elf_layout.layout(raw)
    if main["executable_stack"]:
        issues.append("executable stack requested")
    needed = main["needed"].copy()
    link = main["interpreter"]
    target["interpreter"] = None
    if link:
        hit = fs.lookup(link)
        if hit is None:
            issues.append("unavailable interpreter " + link)
        else:
            real, mode, body = hit
            linker = elf_layout.layout(body, interpreter=True)
            target["interpreter"] = {"path": real, "mode": mode, "layout": linker}
            if elf_layout.overlaps(main["extent"], linker["extent"]):
                issues.append("overlapping interpreter and main")
            if linker["executable_stack"]:
                issues.append("interpreter requests executable stack")
            needed.extend(linker["needed"])
    elif needed:
        issues.append("dynamic imports without interpreter")
    return needed


def inspect(fs, receipt, boot, program, providers, read, tools=()):
    report = {**DIAGNOSTIC, "schema": "kagiroi.abi_prerequisites.v1", "rootfs": receipt,
              "boot_image": boot, "program": program["sha256"], "status": "blocked",
              "issues": [], "missing": [], "dependencies": {}, "interpreter": None,
              "scope": "static-prerequisites", "executed": False, "behavior_verified": False}
    issues = report["issues"]
    try:
        needed = _executable(fs, program, read, report, issues)
        if tools:
            report["tools"] = {}
            for tool in tools:
                name = tool["command"]
                check(name != program["command"] and name not in report["tools"], "duplicate command")
                target = report["tools"][name] = {"program": tool["sha256"]}
                failures = []
                needed.extend(_executable(fs, tool, read, target, failures))
                issues.extend(name + ": " + reason for reason in failures)
        found, missing = dependencies(fs, needed, providers, read)
        report.update(dependencies=found, missing=missing)
        if missing:
            issues.append("unresolved DT_NEEDED")
        if any(k not in found for k in providers):
            issues.append("unused provider")
    except ValueError as exc:
        issues.append(str(exc))
    if not issues:
        report["status"] = "candidate"
    return report


def screen(boot, program, providers, read, image=None, archive=None, tools=()):
    with rootfs.mounted(boot, image=image, archive=archive) as (fs, receipt):
        return inspect(fs, receipt, boot, program, providers, read, tools)
