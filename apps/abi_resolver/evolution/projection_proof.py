"""Bind a generated module and its measurements to the fixed Lean obligations."""
from pathlib import Path
import re

from probe import digest, encode
from evolution import projection_cases as cases, synthesis


def binding(reference, rows, old, new):
    return digest(encode({"generator": 1, "parent": digest(old.encode("ascii")),
                          "module": digest(new.encode("ascii")), "reference": reference, "observed": rows}))


def proposal(reference, rows, old):
    current = synthesis.parse(old)
    for observations in (reference, rows):
        cases.schedule(observations, True)
    change = synthesis.infer(reference, rows, current)
    module = synthesis.render(change["next"])
    if (module == old) != (change["advanced"] == "stable"):
        raise ValueError("unproductive source change")
    return {"inference": change, "source": module,
            "binding": binding(reference, rows, old, module)}


def statement(plan):
    # Only a bounded set of decimals, Booleans and the digest enter Lean.
    inference = plan["inference"]
    model = inference["learned"]
    synthesis.render(model)
    operation = inference["advanced"]
    counts = {"bytes": 0, "mark": 22, "stable": 66}
    if (model["bytes"] is None or model["mark"] is None or operation not in counts
            or type(inference["before"]) is not int or inference["before"] != counts[operation]
            or type(inference["total"]) is not int or inference["total"] != 66):
        raise ValueError("incomplete inference")
    # The arithmetic theorem is the same at each stage, but the first
    # exchange must not yet implement the close-on-exec rules.
    expected = dict(model, mark=None) if operation == "bytes" else model
    if encode(inference["next"]) != encode(expected) or synthesis.render(expected) != plan["source"]:
        raise ValueError("proof does not describe the proposed module")
    values = dict(zip(("A", "B", "C"), model["bytes"], strict=True))
    values["OFF"], values["ON"] = model["mark"]
    stamp = plan["binding"]
    if not re.fullmatch("[a-f0-9]{64}", stamp):
        raise ValueError("invalid projection binding")
    source = Path(__file__).with_name("Projection.lean.in").read_text(encoding="utf-8")
    for key, number in values.items():
        key = "__" + key + "__"
        if source.count(key) != 1:
            raise ValueError("wrong projection template")
        source = source.replace(key, str(number).lower())
    return (source + "\n-- Projection transcript " + stamp + "\n").encode("utf-8")
