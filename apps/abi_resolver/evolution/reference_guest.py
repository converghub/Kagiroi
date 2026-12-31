"""Offline Linux/arm64 reference. Ship no answer, policy or training data here."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from probe import ROOT, encode, read
from evolution import experiment, observations


def main():
    if os.uname().release != "6.1.0-50-cloud-arm64" or os.uname().machine != "aarch64":
        raise RuntimeError("wrong reference guest")
    cfg = json.loads(read(ROOT + "/trial.json"))
    depot, indexes = experiment.files(ROOT, cfg)
    for index, (case, table) in enumerate(zip(cfg["cases"], indexes)):
        paths = depot.paths(table["closure"])
        for label, pipe, fixed in (("file", False, False), ("pipe", True, False),
                                   ("pipe-fixed", True, True)):
            for repeat in range(2):
                result = observations.run(case, paths, None, pipe=pipe, fixed_path=fixed)
                observations.inspect(result, None, False)
                print("REF", index, label, repeat, encode(result).decode(), flush=True)
    if cfg["probes"]:
        for key in experiment.PRIMITIVES:
            for repeat in range(2):
                result = observations.run(None, [], None, primitive=key)
                observations.inspect(result, key, False)
                print("ABI", key, repeat, encode(result).decode(), flush=True)


if __name__ == "__main__":
    main()
