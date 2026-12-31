"""Bind an optional Lean reachability check to one resolved ELF graph."""

import os
from pathlib import Path
import re

from evolution import formal, session
from evolution.image import check, file_sha, read_json
from probe import digest, encode

MODEL = Path(__file__).with_name("DependencyClosure.lean")
THEOREMS = ("supplies", "rowCovered", "complete", "missingRefutes", "transfer",
            "noNewEdges", "preserved", "observedClosure")
CLEAN = "".join(f"'DependencyClosure.{k}' does not depend on any axioms\n"
                for k in THEOREMS).encode("ascii")


def graph(report):
    check(report["status"] == "candidate" and not report["issues"] and not report["missing"],
          "incomplete graph")
    nodes = report["dependencies"]
    # Only integer indices and the fixed-length input digest enter Lean text.
    # A missing name has no fallback. Do not filter any of the recorded edges.
    order = sorted(nodes)
    positions = {name: i for i, name in enumerate(order)}

    def edges(image):
        names = image["needed"]
        check(isinstance(names, list) and all(n in positions for n in names),
              "missing provider in certificate")
        return [positions[n] for n in names]

    roots = []
    for item in (report, *report.get("tools", {}).values()):
        roots += edges(item["layout"])
        if item["interpreter"] is not None:
            roots += edges(item["interpreter"]["layout"])
    return roots, [edges(nodes[n]) for n in order]


def statement(report):
    roots, rows = graph(report)
    # Bind the exact manifest (including all hashes and numbered name order).
    binding = digest(encode(report))
    proof = f"""
namespace DependencyClosure
def observation : Nat := 0x{binding}
def roots : List Nat := {roots}
def table : Table := {rows}
theorem observedClosure {{k : Nat}} (path : Reach roots table k) :
    ∃ dst, row table k = some dst :=
  complete (main := roots) (table := table) rfl path
#print axioms observedClosure
end DependencyClosure
"""
    return MODEL.read_bytes() + proof.encode("utf-8")


def check_graph(work, report, *, verify):
    source = statement(report)
    folder = work / "closure"
    statement_path = folder / "Closure.lean"
    if not verify:
        generation = session.preflight(None)
        folder.mkdir(mode=0o700)
        fd = os.open(statement_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as stream:
            stream.write(source)
        formal.invoke(folder, "check", statement_path)
        formal.invoke(folder, "replay", folder / "check/result.olean")
    else:
        saved = read_json(work / "report.json")["closure"]
        generation = saved["generation"]
        check(re.fullmatch("[a-f0-9]{64}", generation), "bad source generation")
    check(file_sha(statement_path) == digest(source), "different dependency graph")
    checked = folder / "check"
    receipt = formal.receipt(checked, generation, "check", digest(source))
    check((checked / "stdout").read_bytes() == CLEAN and not (checked / "stderr").read_bytes(),
          "unexpected dependency proof output")
    obj = file_sha(checked / "result.olean")
    replay = formal.receipt(folder / "replay", generation, "replay", obj, receipt)
    check(not (folder / "replay/stderr").read_bytes(), "unexpected kernel replay output")
    return {"scope": "numbered-dependency-graph", "generation": generation,
            "source": digest(source), "olean": obj, "check": receipt, "replay": replay}
