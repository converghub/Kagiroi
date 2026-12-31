"""Learn a loader search policy from pinned local providers and real failures.

The rule sees only ELF dependencies and loader errors. The evaluator alone
sees workload expectations. No syscall emulation or system-wide installation.
"""

import os
import re

from elf import dynamic, soname
from probe import digest, read

MODES = ("system", "direct", "closure")
LOADER = re.compile(
    r"^[^\n]+: error while loading shared libraries: ([^:\n]+): "
    r"cannot open shared object file: No such file or directory\n?$"
)


def missing(result):
    if result.get("exit") == 127:
        match = LOADER.fullmatch(result["diagnostic"])
        if match:
            return soname(match.group(1))
    return None


class Depot:
    """One pinned SONAME per immutable directory. Omit all system libraries."""

    def __init__(self, root, providers):
        self.root = root
        self.providers = providers
        self.checked = {}
        if len(set(providers.values())) != len(providers):
            raise ValueError("provider alias")
        for name, sha in providers.items():
            soname(name)
            if not re.fullmatch("[a-f0-9]{64}", sha):
                raise ValueError("bad provider digest")

    def imports(self, name):
        if name not in self.checked:
            sha = self.providers[name]
            folder = self.root + "/" + sha
            if os.listdir(folder) != [name]:
                raise ValueError("unexpected sidecar in provider directory")
            data = read(folder + "/" + name)
            if digest(data) != sha:
                raise ValueError("provider digest mismatch")
            actual, imports = dynamic(data)
            if actual != name:
                raise ValueError("provider SONAME mismatch")
            self.checked[name] = imports
        return self.checked[name]

    def plan(self, dependencies, mode):
        if mode not in MODES:
            raise ValueError("unknown policy")
        if mode == "system":
            return ()
        found = {}
        queue = list(dependencies)
        while queue:
            name = queue.pop()
            if name not in self.providers or name in found:
                continue
            children = self.imports(name)
            found[name] = None
            if mode == "closure":
                queue.extend(children)
        return tuple(sorted(found))

    def paths(self, names):
        return [self.root + "/" + self.providers[name] for name in names]


def choose(evidence, compatible):
    """Require a strict superset of passes. Keep the simpler rule on a tie."""
    best = "system"
    for mode in MODES[1:]:
        if mode in evidence and compatible[mode] > compatible[best]:
            best = mode
    return best
