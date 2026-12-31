"""Check each guest choice over the full offered and requested name space."""
import os
from pathlib import Path

from evolution import demand, formal
from evolution.image import check, file_sha
from probe import digest, encode

MODEL = Path(__file__).with_name("Demand.lean")
THEOREMS = ("keep", "add", "newSlot", "denied", "unrequested", "least", "idempotent", "runExact",
            "keepAll", "origin", "noCrossRound", "sameEvidence", "reindex", "stillAuthorized",
            "observedSelection", "observedPermission", "observedDelta")
CLEAN = "".join(f"'Demand.{name}' does not depend on any axioms\n" for name in THEOREMS).encode()


def masks(hints, answer):
    """Number every key independently of the selected subset.

    An observed but unavailable request gets its own bit, with permission
    false. Versions cannot change in this encoding. A slot is bound to its
    immutable content and package hashes by the checked manifest.
    """
    offer, active = hints["available"], hints["active"]
    for bound in (active, answer["selected"], answer["add"]):
        demand.catalog(offer, bound)
    keys = lambda items: {(k, n) for k, names in items.items() for n in names}
    requests = {tuple(request) for request in answer["requested"]}
    positions = sorted(keys(offer) | requests)
    numbers = {key: 1 << i for i, key in enumerate(positions)}

    def bits(names):
        return sum(numbers[k] for k in names)

    return (bits(keys(active)), bits(keys(offer)), bits(requests),
            bits(keys(answer["selected"])), bits(keys(answer["add"])))


def statement(hints, answer):
    words = masks(hints, answer)
    width = max(1, *(w.bit_length() for w in words))
    check(width <= 2048 + 1024 + demand.MAX_ROWS, "excessive demand certificate")
    # Each word uses the same complete numbering, including denied requests.
    chunks = ["⟨" + ", ".join(str((v >> pos) & 0xffffffff) for v in words) + "⟩"
              for pos in range(0, width, 32)]
    batches = ",\n  ".join("[" + ", ".join(chunks[i:i+8]) + "]"
                            for i in range(0, len(chunks), 8))
    binding = digest(encode([hints, answer]))
    code = f"""
namespace Demand
def ledger : Nat := 0x{binding}
def entries : List (List Chunk) := [
  {batches}]
theorem observedSelection : checkBatches selected entries = true := rfl
theorem observedPermission : checkBatches permitted entries = true := rfl
theorem observedDelta : checkBatches additions entries = true := rfl
#print axioms observedSelection
#print axioms observedPermission
#print axioms observedDelta
end Demand
"""
    return MODEL.read_bytes() + code.encode()


def certify(work, generation, hints, answer, verify):
    source = statement(hints, answer)
    folder = work / "proof"
    path = folder / "Demand.lean"
    if not verify:
        folder.mkdir(mode=0o700)
        with os.fdopen(os.open(path, os.O_EXCL | os.O_CREAT | os.O_WRONLY, 0o600), "wb") as out:
            out.write(source)
        formal.invoke(folder, "check", path)
        formal.invoke(folder, "replay", folder / "check/result.olean")
    check(file_sha(path) == digest(source), "changed demand statement")
    checked = folder / "check"
    receipt = formal.receipt(checked, generation, "check", digest(source))
    check((checked / "stdout").read_bytes() == CLEAN and not (checked / "stderr").read_bytes(),
          "unexpected demand dependencies")
    obj = file_sha(checked / "result.olean")
    replay = formal.receipt(folder / "replay", generation, "replay", obj, receipt)
    check(not (folder / "replay/stderr").read_bytes(), "unexpected replay diagnostics")
    return {"scope": "numbered-demand-step", "generation": generation, "source": digest(source),
            "olean": obj, "check": receipt, "replay": replay}
