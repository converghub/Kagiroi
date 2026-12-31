#!/usr/bin/python3.11 -I
"""Run only in the standalone Linux reference VM."""

import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from probe import ROOT, encode, fingerprint, measure, read

config = json.loads(read(ROOT + "/trial.json"))
paths = [ROOT + "/pool/" + sha for sha in sorted(config["providers"].values())]
for attempt in range(2):
    if attempt:
        time.sleep(2)
    for case in config["cases"]:
        result = measure(case, paths)
        print("REFERENCE", attempt, case["command"], encode(fingerprint(result)).decode(),
              flush=True)
